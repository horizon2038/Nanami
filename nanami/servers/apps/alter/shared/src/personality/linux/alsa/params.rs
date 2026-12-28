//! Linux LP64 snd_pcm_hw_params. Project the *tuples* advertised by the
//! audio service onto ALSA masks and intervals. Refining a rate or a channel
//! count must also remove formats available only on other profiles.
use nanami_uapi::audio::{Format, Profile, Sample};

pub(super) const BYTES: usize = 608;
const INTERVALS: usize = 260;
const PERIOD_TIME: usize = 4;
const BUFFER_TIME: usize = 8;
const OPEN_MIN: u32 = 1;
const OPEN_MAX: u32 = 2;
const INTEGER: u32 = 4;
const MMAP_INTERLEAVED: usize = 0;
const RW_INTERLEAVED: usize = 3;
const PARAMS: usize = 12;
// MMAP, MMAP_VALID, INTERLEAVED, BLOCK_TRANSFER, EXPLICIT_SYNC, NO_REWINDS.
// The data ring is shared. Application and hardware pointers use SYNC_PTR.
const INFO: u32 = 3 | 0x100 | 0x1_0000 | 0x1000_0000 | 0x2000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Config {
    pub format: Format,
    pub mmap: bool,
    pub period: usize,
    pub buffer: usize,
}

pub(super) fn get(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

pub(super) fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn sample_number(sample: Sample) -> usize {
    match sample {
        Sample::U8 => 1,
        Sample::S16Le => 2,
        Sample::S32Le => 10,
        Sample::FloatLe => 14,
        Sample::S24PackedLe => 32,
    }
}

fn allows(data: &[u8], index: usize, bit: usize) -> bool {
    data[4 + index * 32 + bit / 8] & (1 << (bit % 8)) != 0
}

#[derive(Clone, Copy)]
struct Range {
    lo: u32,
    hi: u32,
    flags: u32,
}

impl Range {
    const EMPTY: Self = Self {
        lo: u32::MAX,
        hi: 0,
        flags: INTEGER,
    };

    fn read(data: &[u8], index: usize) -> Option<Self> {
        let offset = INTERVALS + index * 12;
        let flags = get(data, offset + 8);
        let lo = get(data, offset);
        let hi = get(data, offset + 4);
        if flags & 8 != 0 || lo > hi || (lo == hi && flags & 3 != 0) {
            return None;
        }
        if matches!(index, PERIOD_TIME | BUFFER_TIME) && flags & INTEGER == 0 {
            return Some(Self {
                lo,
                hi,
                flags: flags & 3,
            });
        }
        let lo = lo.checked_add(flags & OPEN_MIN)?;
        let hi = hi.checked_sub((flags & OPEN_MAX) >> 1)?;
        (lo <= hi).then_some(Self {
            lo,
            hi,
            flags: INTEGER,
        })
    }

    fn contains(self, value: u32) -> bool {
        self.lo <= value && value <= self.hi
    }

    fn include(&mut self, value: u32) {
        self.lo = self.lo.min(value);
        self.hi = self.hi.max(value);
    }

    // An exact frame count can span a fractional microsecond. ALSA
    // represents 2048 frames at 48 kHz by the open interval (42666,42667).
    // On ties a closed endpoint includes the neighbouring integral value.
    fn include_time(&mut self, frames: u32, rate: u32) {
        let numerator = u64::from(frames) * 1_000_000;
        let lo = (numerator / u64::from(rate)) as u32;
        let hi = numerator.div_ceil(u64::from(rate)) as u32;
        let fractional = lo != hi;
        if lo < self.lo || (lo == self.lo && !fractional) {
            self.lo = lo;
            self.flags = (self.flags & !OPEN_MIN) | u32::from(fractional);
        }
        if hi > self.hi || (hi == self.hi && !fractional) {
            self.hi = hi;
            self.flags = (self.flags & !OPEN_MAX) | (u32::from(fractional) << 1);
        }
    }

    // Invert the constraint on n * scale / denominator with exact
    // cross-products. Only open endpoints exclude equality.
    fn constrain(self, n: &mut Range, scale: u64, denominator: u64) -> Option<()> {
        let lo =
            (self.lo as u64 * denominator + u64::from(self.flags & OPEN_MIN != 0)).div_ceil(scale);
        let hi = (self.hi as u64 * denominator)
            .checked_sub(u64::from(self.flags & OPEN_MAX != 0))?
            / scale;
        n.lo = n.lo.max(u32::try_from(lo).ok()?);
        n.hi = n.hi.min(hi.min(u32::MAX as u64) as u32);
        (n.lo <= n.hi).then_some(())
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

type Values = [Range; PARAMS];

fn period_range(profile: Profile, count: u32, limits: &Values) -> Option<Range> {
    let bytes = profile.format.frame_bytes() as u64;
    let rate = profile.format.rate as u64;
    let count = count as u64;
    let capacity = profile.capacity.min(u32::MAX as usize / bytes as usize);
    let mut period = Range {
        lo: 1,
        hi: (capacity / count as usize) as u32,
        flags: INTEGER,
    };
    limits[PERIOD_TIME].constrain(&mut period, 1_000_000, rate)?;
    limits[5].constrain(&mut period, 1, 1)?;
    limits[6].constrain(&mut period, bytes, 1)?;
    limits[BUFFER_TIME].constrain(&mut period, 1_000_000 * count, rate)?;
    limits[9].constrain(&mut period, count, 1)?;
    limits[10].constrain(&mut period, bytes * count, 1)?;
    // If the application explicitly requires integral times, intersect
    // the endpoints with the corresponding frame step. The buffer step
    // divides the period step because buffer = period * count.
    let whole = profile.format.rate / gcd(profile.format.rate, 1_000_000);
    let step = if limits[PERIOD_TIME].flags & INTEGER != 0 {
        whole
    } else if limits[BUFFER_TIME].flags & INTEGER != 0 {
        whole / gcd(whole, count as u32)
    } else {
        1
    };
    period.lo = period.lo.div_ceil(step).checked_mul(step)?;
    period.hi -= period.hi % step;
    (period.lo <= period.hi).then_some(period)
}

fn include(output: &mut Values, format: Format, period: u32, count: u32) {
    let bytes = format.frame_bytes() as u32;
    let buffer = period * count;
    let values = [
        (format.sample.bytes() * 8) as u32,
        bytes * 8,
        format.channels as u32,
        format.rate,
        0,
        period,
        period * bytes,
        count,
        0,
        buffer,
        buffer * bytes,
        0,
    ];
    for (index, value) in values.into_iter().enumerate() {
        match index {
            PERIOD_TIME => output[index].include_time(period, format.rate),
            BUFFER_TIME => output[index].include_time(buffer, format.rate),
            _ => output[index].include(value),
        }
    }
}

pub(super) fn refine(data: &mut [u8; BYTES], profiles: &[Profile], select: bool) -> Option<Config> {
    let rw = allows(data, 0, RW_INTERLEAVED);
    let mmap = allows(data, 0, MMAP_INTERLEAVED);
    if (!rw && !mmap) || !allows(data, 2, 0) {
        return None;
    }
    let mut limits = [Range::EMPTY; PARAMS];
    for (index, slot) in limits.iter_mut().enumerate() {
        *slot = Range::read(data, index)?;
    }
    if !limits[11].contains(0) {
        return None;
    }
    let mut output = [Range::EMPTY; PARAMS];
    let mut formats = 0u64;
    let mut first = None;
    for mut profile in profiles.iter().copied() {
        let f = profile.format;
        if f.channels == 0
            || f.rate == 0
            || !allows(data, 1, sample_number(f.sample))
            || !limits[0].contains((f.sample.bytes() * 8) as u32)
            || !limits[1].contains((f.frame_bytes() * 8) as u32)
            || !limits[2].contains(f.channels as u32)
            || !limits[3].contains(f.rate)
        {
            continue;
        }
        // A single SYNC_PTR commit must fit one service transaction. An
        // ordinary write can return a short count and use a larger buffer.
        if !rw {
            profile.capacity = profile
                .capacity
                .min(nanami_uapi::audio::WINDOW_BYTES / f.frame_bytes());
        }
        // The PCM adapter accepts integral periods. Intersect the endpoints
        // for each count instead of walking a guest-supplied number of frames.
        for count in limits[7].lo.max(2)..=limits[7].hi.min(32) {
            let Some(r) = period_range(profile, count, &limits) else {
                continue;
            };
            if first.is_none() || (count == 4 && first.is_some_and(|c: Config| c.format == f)) {
                first = Some(Config {
                    format: f,
                    mmap: !rw,
                    period: r.hi as usize,
                    buffer: (r.hi * count) as usize,
                });
            }
            formats |= 1 << sample_number(f.sample);
            include(&mut output, f, r.lo, count);
            include(&mut output, f, r.hi, count);
        }
        if select && first.is_some() {
            break;
        }
    }
    let config = first?;
    if select {
        formats = 1 << sample_number(config.format.sample);
        output = [Range::EMPTY; PARAMS];
        include(
            &mut output,
            config.format,
            config.period as u32,
            (config.buffer / config.period) as u32,
        );
    }
    let mut changed = get(data, 516);
    let access = (u64::from(rw) << RW_INTERLEAVED)
        | (u64::from(mmap && (!select || !rw)) << MMAP_INTERLEAVED);
    for (index, mask) in [access, formats, 1].into_iter().enumerate() {
        let offset = 4 + 32 * index;
        let mut bits = [0u8; 32];
        bits[..8].copy_from_slice(&mask.to_le_bytes());
        if data[offset..offset + 32] != bits {
            changed |= 1 << index;
            data[offset..offset + 32].copy_from_slice(&bits);
        }
    }
    for (index, bounds) in output.iter().enumerate() {
        let offset = INTERVALS + index * 12;
        let flags = if matches!(index, PERIOD_TIME | BUFFER_TIME) && bounds.lo != bounds.hi {
            (bounds.flags & 3) | (limits[index].flags & INTEGER)
        } else {
            INTEGER
        };
        if get(data, offset) != bounds.lo
            || get(data, offset + 4) != bounds.hi
            || get(data, offset + 8) != flags
        {
            changed |= 1 << (8 + index);
            put(data, offset, bounds.lo);
            put(data, offset + 4, bounds.hi);
            put(data, offset + 8, flags);
        }
    }
    put(data, 512, 0);
    put(data, 516, changed);
    put(data, 520, INFO);
    put(
        data,
        524,
        if output[0].lo == output[0].hi {
            output[0].lo
        } else {
            0
        },
    );
    let rate_known = output[3].lo == output[3].hi;
    put(data, 528, if rate_known { config.format.rate } else { 0 });
    put(data, 532, u32::from(rate_known));
    data[536..].fill(0);
    Some(config)
}
