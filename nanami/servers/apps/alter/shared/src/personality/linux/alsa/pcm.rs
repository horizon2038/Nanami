//! Interleaved write and mmap playback. The native server supplies an absolute played
//! count. Only ALSA's exported pointers wrap at the negotiated boundary.
use super::*;
use params::{get, put, Config};

const EBADFD: i32 = 77; // fd is valid but the PCM state disallows this operation
const OPEN: u32 = 0;
const SETUP: u32 = 1;
const PREPARED: u32 = 2;
const RUNNING: u32 = 3;
const XRUN: u32 = 4;
const DRAINING: u32 = 5;
pub(super) const DRAIN: Word = 0x4144;
pub(super) const WRITEI: Word = 0x4018_4150;

fn word(data: &[u8], offset: usize) -> Word {
    Word::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn set(data: &mut [u8], offset: usize, value: Word) {
    data[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn stamp(data: &mut [u8], offset: usize, time: (Word, Word)) {
    set(data, offset, time.0);
    set(data, offset + 8, time.1);
}

struct Stream {
    output: audio::Playback,
    config: Config,
    state: u32,
    written: Word,
    played: Word,
    avail_max: Word,
    boundary: Word,
    start: Word,
    stop: Word,
    avail_min: Word,
    trigger: (Word, Word),
    samples: Vec<u8>,
    // Lower time bound of the last observed hardware position.
    sync_sample: Option<(Word, Word)>,
}

impl Stream {
    fn new(output: audio::Playback, config: Config) -> Self {
        let mut boundary = config.buffer;
        while boundary <= (isize::MAX as Word - config.buffer) / 2 {
            boundary *= 2;
        }
        Self {
            output,
            config,
            state: SETUP,
            written: 0,
            played: 0,
            avail_max: 0,
            boundary,
            start: 1,
            stop: config.buffer,
            avail_min: config.period,
            trigger: (0, 0),
            samples: Vec::new(),
            sync_sample: None,
        }
    }

    fn prepare(&mut self) -> Result<(), i32> {
        if matches!(self.state, RUNNING | DRAINING) {
            return Err(EBUSY);
        }
        self.output.prepare().map_err(error)?;
        self.written = 0;
        self.played = 0;
        self.avail_max = 0;
        self.trigger = (0, 0);
        self.sync_sample = None;
        self.state = PREPARED;
        Ok(())
    }

    fn check(&self) -> Result<(), i32> {
        match self.state {
            XRUN => Err(EPIPE),
            PREPARED | RUNNING | DRAINING => Ok(()),
            _ => Err(EBADFD),
        }
    }

    fn delay(&self) -> Word {
        self.written - self.played
    }
    fn available(&self) -> Word {
        self.config.buffer - self.delay()
    }

    fn refresh(&mut self) -> Result<(), i32> {
        if !matches!(self.state, RUNNING | DRAINING) {
            return Ok(());
        }
        let (played, state) = self.output.position().map_err(error)?;
        if played < self.played || played > self.written {
            return Err(EIO);
        }
        self.played = played;
        self.avail_max = self.avail_max.max(self.available());
        self.state = match state {
            audio::STOPPED if self.state == DRAINING && self.delay() == 0 => SETUP,
            audio::DRAINING => DRAINING,
            audio::PLAYING if self.available() >= self.stop => {
                self.output.stop().map_err(error)?;
                XRUN
            }
            audio::PLAYING => RUNNING,
            audio::XRUN => XRUN,
            _ => return Err(EIO),
        };
        Ok(())
    }

    // WRITE and explicit POSITION return an observed playback head.
    // The last monotonic reading bounds the observation from below,
    // so an old reading can only shorten reuse. Avoid another HPET read
    // here. SYNC_PTR always checks against a fresh clock sample.
    fn sample_time(&self, r: &Runtime) -> Option<(Word, Word)> {
        (self.state == RUNNING && r.monotonic_tick_hz != 0)
            .then_some((r.monotonic_ticks, r.monotonic_tick_hz))
    }

    // APPL | AVAIL_MIN without HWSYNC asks for both pointers without a
    // hardware sync. libasound issues several such reads per write. Return
    // only observed progress, for less than a period and at most 2 ms.
    fn sync_position(&mut self, r: &mut Runtime, flags: u32, timestamps: bool) -> Result<(), i32> {
        let cacheable = flags == (2 | 4)
            && !timestamps
            && self.state == RUNNING
            && self.stop >= self.config.buffer
            && self.delay() >= self.config.period;
        let now = if cacheable && refresh_clock(r).is_ok() {
            Some((r.monotonic_ticks, r.monotonic_tick_hz))
        } else {
            None
        };
        if let (Some((at, rate)), Some((ticks, hz))) = (self.sync_sample, now) {
            if rate == hz && ticks >= at {
                let age = (ticks - at) as u128;
                if age * 1000 < 2 * hz as u128
                    && age * (self.config.format.rate as u128)
                        < self.config.period as u128 * hz as u128
                {
                    return Ok(());
                }
            }
        }
        self.sync_sample = None;
        self.refresh()?;
        self.sync_sample = now;
        Ok(())
    }

    fn start(&mut self, time: (Word, Word)) -> Result<(), i32> {
        if self.state != PREPARED {
            return Err(EBADFD);
        }
        if self.delay() == 0 {
            return Err(EPIPE);
        }
        self.output.start().map_err(error)?;
        self.trigger = time;
        self.state = RUNNING;
        Ok(())
    }

    fn drain(&mut self, r: &mut Runtime, clock: u32) -> Result<(), i32> {
        self.refresh()?;
        match self.state {
            SETUP => return Ok(()),
            XRUN => return self.drop_samples(),
            PREPARED | RUNNING => {
                if self.state == PREPARED {
                    self.trigger = now(r, clock)?;
                }
                self.output.drain().map_err(error)?;
                self.state = DRAINING;
                self.refresh()?;
            }
            _ => {}
        }
        if self.state == DRAINING {
            return Err(EAGAIN);
        }
        Ok(())
    }

    fn drop_samples(&mut self) -> Result<(), i32> {
        self.output.stop().map_err(error)?;
        self.played = self.written;
        self.state = SETUP;
        Ok(())
    }

    fn reserve(&mut self, bytes: usize) -> Result<(), i32> {
        if self.samples.len() < bytes {
            self.samples
                .try_reserve_exact(bytes - self.samples.len())
                .map_err(|_| ENOMEM)?;
            self.samples.resize(bytes, 0);
        }
        Ok(())
    }

    // For mmap, libasound explicitly starts playback after advancing
    // appl_ptr. Unlike writei, committing samples must not auto-start it.
    fn commit(&mut self, r: &Runtime, appl: Word, hwsync: bool) -> Result<(), i32> {
        if !self.config.mmap {
            return Err(EINVAL);
        }
        // The head can advance while the mixer fills the ring. If the
        // commit already fits, WRITE supplies both progress and underrun
        // status. An explicit HWSYNC or early stop still needs POSITION.
        let mut count = ring::committed(self.written, appl, self.boundary, self.available());
        if hwsync || self.state != RUNNING || self.stop < self.config.buffer || count.is_none() {
            self.refresh()?;
            count = ring::committed(self.written, appl, self.boundary, self.available());
        }
        self.check()?;
        if self.state == DRAINING {
            return Err(EBADFD);
        }
        let count = count.ok_or(EINVAL)?;
        let id = r.audio.ring.ok_or(EBADFD)?;
        let width = self.config.format.frame_bytes();
        let bytes = count * width;
        self.reserve(bytes)?;
        // The open PCM holds the page object. Wrapping frames may straddle
        // either a page boundary or the end of the non-page-aligned ring.
        unsafe {
            ring::read(
                (self.written % self.config.buffer) * width,
                self.config.buffer * width,
                LINUX_PAGE_SIZE,
                &mut self.samples[..bytes],
                |index| memfd::page(r, id, index),
            )?;
        }
        let sample = self.sample_time(r);
        if self.submit(count)? != count {
            // SYNC_PTR cannot report a short commit. Require PREPARE
            // before libasound may overwrite the partially consumed ring.
            self.state = XRUN;
            self.output.stop().map_err(error)?;
            return Err(EPIPE);
        }
        self.sync_sample = sample;
        Ok(())
    }

    fn write(&mut self, r: &Runtime, pid: Word, buffer: Word, frames: Word) -> Result<Word, i32> {
        if self.config.mmap {
            return Err(EBADFD);
        }
        if frames == 0 {
            return Ok(0);
        }
        // Only this PCM can enqueue samples. Until WRITE, the hardware can
        // only increase free space or underrun. WRITE advances the device
        // and reports both progress and underrun itself. A lower stop
        // threshold still needs a position check before accepting data.
        if self.state != RUNNING || self.stop < self.config.buffer || self.available() < frames {
            self.refresh()?;
        }
        self.check()?;
        if self.state == DRAINING {
            return Err(EBADFD);
        }
        let width = self.config.format.frame_bytes();
        let frames = frames
            .min(self.available())
            .min(audio::WINDOW_BYTES / width);
        if frames == 0 {
            return Err(EAGAIN);
        }
        let bytes = frames * width;
        self.reserve(bytes)?;
        // Copy only the submitted bytes. No guest pointer or reference into
        // guest memory is retained while the caller is parked.
        read_guest_slice(r, pid, buffer, &mut self.samples[..bytes])?;
        let sample = self.sample_time(r);
        let written = self.submit(frames)?;
        self.sync_sample = sample;
        Ok(written)
    }

    fn submit(&mut self, frames: Word) -> Result<Word, i32> {
        let bytes = frames * self.config.format.frame_bytes();
        let (accepted, played) = match self.output.write(&self.samples[..bytes]) {
            Ok(reply) => reply,
            Err(e) => {
                let errno = error(e);
                if errno == EPIPE {
                    // An underrun can first be observed at WRITE. Recover
                    // the final played count for a subsequent STATUS.
                    let _ = self.refresh();
                    self.state = XRUN;
                }
                return Err(errno);
            }
        };
        if played < self.played || played > self.written || accepted > frames {
            return Err(EIO);
        }
        self.played = played;
        // Count free space at the start of the accepted write, including
        // progress since the caller's last POSITION.
        if self.state == RUNNING {
            self.avail_max = self.avail_max.max(self.available());
        }
        self.written = self.written.checked_add(accepted).ok_or(EIO)?;
        if accepted == 0 {
            return Err(EAGAIN);
        }
        Ok(accepted)
    }
}

fn now(r: &mut Runtime, clock: u32) -> Result<(Word, Word), i32> {
    if clock == 0 {
        return realtime::realtime(r);
    }
    refresh_clock(r)?;
    Ok(split_ticks(r.monotonic_ticks, r.monotonic_tick_hz))
}

pub(super) struct Pcm {
    pub id: Word,
    pub status: Word,
    stream: Option<Stream>,
    clock: u32,
    timestamps: bool,
}

impl Pcm {
    pub(super) fn new(id: Word, status: Word) -> Self {
        Self {
            id,
            status,
            stream: None,
            clock: 0,
            timestamps: false,
        }
    }

    fn stream(&mut self) -> Result<&mut Stream, i32> {
        self.stream.as_mut().ok_or(EBADFD)
    }

    pub(super) fn mapped_bytes(&self) -> Result<Word, i32> {
        let s = self.stream.as_ref().ok_or(EBADFD)?;
        if !s.config.mmap {
            return Err(EINVAL);
        }
        Ok(s.config.buffer * s.config.format.frame_bytes())
    }

    pub(super) fn free(&mut self, r: &mut Runtime) -> Result<(), i32> {
        if let Some(id) = r.audio.ring.take() {
            memfd::collect(r, id);
        }
        if let Some(stream) = self.stream.take() {
            stream.output.close().map_err(error)?;
        }
        Ok(())
    }

    fn hw_params(
        &mut self,
        r: &mut Runtime,
        pid: Word,
        arg: Word,
        select: bool,
    ) -> Result<(), i32> {
        let mut data = read_guest_bytes::<{ params::BYTES }>(r, pid, arg)?;
        let device = r.audio.device.get().ok_or(ENODEV)?;
        let config = params::refine(&mut data, &device.profiles, select).ok_or(EINVAL)?;
        if select {
            if self
                .stream
                .as_ref()
                .is_some_and(|s| matches!(s.state, RUNNING | DRAINING))
            {
                return Err(EBUSY);
            }
            let port = device.port;
            self.free(r)?;
            let output = audio::Playback::open(port, config.format).map_err(error)?;
            self.stream = Some(Stream::new(output, config));
        }
        if let Err(e) = write_guest_bytes(r, pid, arg, &data) {
            if select {
                let _ = self.free(r);
            }
            return Err(e);
        }
        Ok(())
    }

    fn sw_params(&mut self, r: &mut Runtime, pid: Word, arg: Word) -> Result<(), i32> {
        let mut data = read_guest_bytes::<136>(r, pid, arg)?;
        let mode = get(&data, 0);
        let clock = if get(&data, 72) >= 0x2000c {
            get(&data, 76)
        } else {
            self.clock
        };
        let avail = word(&data, 16);
        if mode > 1 || clock > 2 || avail == 0 || get(&data, 4) != 1 {
            return Err(EINVAL);
        }
        let stream = self.stream()?;
        set(&mut data, 64, stream.boundary);
        write_guest_bytes(r, pid, arg, &data)?;
        stream.avail_min = avail;
        stream.start = word(&data, 32);
        stream.stop = word(&data, 40);
        self.clock = clock;
        self.timestamps = mode != 0;
        Ok(())
    }

    fn sync_ptr(&mut self, r: &mut Runtime, pid: Word, arg: Word) -> Result<(), i32> {
        let mut data = read_guest_bytes::<136>(r, pid, arg)?;
        let flags = get(&data, 0);
        if flags & !7 != 0 {
            return Err(EINVAL);
        }
        let appl = word(&data, 72);
        let avail = word(&data, 80);
        data[4..].fill(0);
        if let Some(s) = &mut self.stream {
            // SYNC_PTR_APPL and AVAIL_MIN mean "read from the driver".
            if flags & 2 == 0 && appl != s.written % s.boundary {
                s.commit(r, appl, flags & 1 != 0)?;
                r.readiness_changes |= crate::state::readiness::READY_OBJECT;
            } else {
                s.sync_position(r, flags, self.timestamps)?;
            }
            if flags & 4 == 0 && avail != 0 {
                s.avail_min = avail;
            }
            put(&mut data, 8, s.state);
            set(&mut data, 16, s.played % s.boundary);
            if self.timestamps {
                stamp(&mut data, 24, now(r, self.clock)?);
            }
            set(&mut data, 72, s.written % s.boundary);
            set(&mut data, 80, s.avail_min);
        }
        write_guest_bytes(r, pid, arg, &data)
    }

    fn status(&mut self, r: &mut Runtime, pid: Word, arg: Word) -> Result<(), i32> {
        let mut data = [0; 152];
        put(&mut data, 0, OPEN);
        if let Some(s) = &mut self.stream {
            s.refresh()?;
            put(&mut data, 0, s.state);
            stamp(&mut data, 8, s.trigger);
            if self.timestamps {
                stamp(&mut data, 24, now(r, self.clock)?);
            }
            set(&mut data, 40, s.written % s.boundary);
            set(&mut data, 48, s.played % s.boundary);
            set(&mut data, 56, s.delay());
            set(&mut data, 64, s.available());
            set(&mut data, 72, s.avail_max.max(s.available()));
            s.avail_max = 0;
        }
        write_guest_bytes(r, pid, arg, &data)
    }

    fn transfer(
        &mut self,
        r: &mut Runtime,
        pid: Word,
        buffer: Word,
        frames: Word,
    ) -> Result<Word, i32> {
        let clock = self.clock;
        let s = self.stream()?;
        let written = s.write(r, pid, buffer, frames)?;
        if written != 0 && s.state == PREPARED && s.delay() >= s.start {
            s.start(now(r, clock)?)?;
            r.readiness_changes |= crate::state::readiness::READY_OBJECT;
        }
        Ok(written)
    }

    pub(super) fn write_bytes(
        &mut self,
        r: &mut Runtime,
        pid: Word,
        buffer: Word,
        bytes: Word,
    ) -> Result<Word, i32> {
        let width = self.stream()?.config.format.frame_bytes();
        if bytes % width != 0 {
            return Err(EINVAL);
        }
        self.transfer(r, pid, buffer, bytes / width)
            .map(|frames| frames * width)
    }

    // Return a poll mask and a delay until the next possible transition.
    // Full buffers use avail_min; drain waits for all submitted frames.
    pub(super) fn poll(&mut self, drain: bool) -> Result<(i16, Option<u128>), i32> {
        let Some(s) = &mut self.stream else {
            return Ok((LINUX_POLLERR, None));
        };
        s.refresh()?;
        let pending = match s.state {
            SETUP if drain => return Ok((LINUX_POLLOUT, None)),
            // The provider may still be draining after the playback
            // counter reaches the last frame submitted by the application.
            DRAINING if s.delay() == 0 => return Ok((0, Some(4_000_000))),
            DRAINING => s.delay(),
            RUNNING | PREPARED if s.available() >= s.avail_min => {
                return Ok((LINUX_POLLOUT | LINUX_POLLWRNORM, None))
            }
            RUNNING => s.avail_min.saturating_sub(s.available()).min(s.delay()),
            PREPARED => return Ok((0, None)),
            _ => return Ok((LINUX_POLLERR, None)),
        };
        let ns = (pending as u128 * 1_000_000_000).div_ceil(s.config.format.rate as u128);
        Ok((0, Some(ns.clamp(1_000_000, 25_000_000))))
    }

    pub(super) fn ioctl(
        &mut self,
        r: &mut Runtime,
        pid: Word,
        request: Word,
        arg: Word,
    ) -> Result<Word, i32> {
        let clock = self.clock;
        match request {
            0x8004_4100 => write_guest_bytes(r, pid, arg, &0x20012u32.to_le_bytes())?,
            0x4004_4104 => {
                let _ = read_guest_u32(r, pid, arg)?;
            } // USER_PVERSION
            0x8120_4101 => control::pcm_info(r, pid, arg, false)?,
            0x4004_4102 | 0x4004_4103 => {
                let value = read_guest_u32(r, pid, arg)?;
                if request == 0x4004_4102 && value <= 1 {
                    self.timestamps = value == 1;
                } else if request == 0x4004_4103 && value <= 2 {
                    self.clock = value;
                } else {
                    return Err(EINVAL);
                }
            }
            0xc260_4110 | 0xc260_4111 => self.hw_params(r, pid, arg, request & 1 != 0)?,
            0x4112 => self.free(r)?,
            0xc088_4113 => self.sw_params(r, pid, arg)?,
            0x8098_4120 | 0xc098_4124 => self.status(r, pid, arg)?,
            0x8008_4121 | 0x4122 => {
                let s = self.stream()?;
                let sample = s.sample_time(r);
                s.refresh()?;
                s.sync_sample = sample;
                s.check()?;
                if request != 0x4122 {
                    write_guest_words(r, pid, arg, [s.delay()])?;
                }
            }
            0xc088_4123 => self.sync_ptr(r, pid, arg)?,
            0x8018_4132 => {
                let f = self.stream()?.config.format;
                let channel = read_guest_u32(r, pid, arg)?;
                if channel >= f.channels as u32 {
                    return Err(EINVAL);
                }
                let mut data = [0; 24];
                put(&mut data, 0, channel);
                put(&mut data, 16, channel * (f.sample.bytes() * 8) as u32);
                put(&mut data, 20, (f.frame_bytes() * 8) as u32);
                write_guest_bytes(r, pid, arg, &data)?;
            }
            0x4140 => self.stream()?.prepare()?,
            0x4142 => self.stream()?.start(now(r, clock)?)?,
            0x4143 => self.stream()?.drop_samples()?,
            DRAIN => self.stream()?.drain(r, clock)?,
            0x4148 => {
                let s = self.stream()?;
                if s.state != RUNNING {
                    return Err(EBADFD);
                }
                s.output.stop().map_err(error)?;
                s.state = XRUN;
            }
            WRITEI => {
                let [_, buffer, frames] = read_guest_words(r, pid, arg)?;
                let done = self.transfer(r, pid, buffer, frames)?;
                write_guest_words(r, pid, arg, [done])?;
            }
            _ => return Err(ENOTTY),
        }
        if matches!(
            request,
            0x4112 | 0xc088_4113 | 0x4140 | 0x4142 | 0x4143 | DRAIN | 0x4148
        ) {
            r.readiness_changes |= crate::state::readiness::READY_OBJECT;
        }
        Ok(0)
    }
}
