//! Linux 64-bit sound control ABI. One playback subdevice, no capture
//! endpoint, MIDI device or hardware mixer is implied by a PCM profile.
use super::*;
use params::{get, put};

pub(super) struct Control {
    pub status: Word,
    pub subscribed: bool,
}

fn text(data: &mut [u8], offset: usize, value: &[u8]) {
    data[offset..offset + value.len()].copy_from_slice(value);
}

pub(super) fn pcm_info(r: &Runtime, pid: Word, arg: Word, free: bool) -> Result<(), i32> {
    let mut info = [0; 288];
    text(&mut info, 16, b"Nanami");
    text(&mut info, 80, b"Nanami PCM");
    text(&mut info, 160, b"Playback");
    put(&mut info, 200, 1);
    put(&mut info, 204, u32::from(free));
    write_guest_bytes(r, pid, arg, &info)
}

pub(super) fn ioctl(
    r: &mut Runtime,
    pid: Word,
    id: Word,
    request: Word,
    arg: Word,
) -> Result<Word, i32> {
    if !r.audio.controls.contains_key(&id) {
        return Err(EBADF);
    }
    match request {
        0x8004_5500 => write_guest_bytes(r, pid, arg, &0x20009u32.to_le_bytes())?, // PVERSION
        0x8178_5501 => {
            let mut info = [0u8; 376];
            text(&mut info, 8, b"Nanami");
            text(&mut info, 24, b"Nanami");
            text(&mut info, 40, b"Nanami Audio");
            text(&mut info, 72, b"Nanami Audio Service");
            write_guest_bytes(r, pid, arg, &info)?;
        }
        0xc050_5510 => {
            // ELEM_LIST
            let mut list = read_guest_bytes::<80>(r, pid, arg)?;
            list[8..16].fill(0);
            write_guest_bytes(r, pid, arg, &list)?;
        }
        0xc110_5511 | 0xc4c8_5512 | 0xc4c8_5513 => return Err(ENOENT),
        0xc004_5516 => {
            let value = read_guest_u32(r, pid, arg)? as i32;
            let control = r.audio.controls.get_mut(&id).ok_or(EBADF)?;
            if value < 0 {
                let enabled = u32::from(control.subscribed);
                write_guest_bytes(r, pid, arg, &enabled.to_le_bytes())?;
            } else {
                control.subscribed = value != 0;
            }
        }
        0x8004_5530 | 0xc004_5540 | 0xc004_5520 => {
            // PCM / RAWMIDI / HWDEP_NEXT_DEVICE
            let current = read_guest_u32(r, pid, arg)? as i32;
            let next = if request == 0x8004_5530 && current < 0 {
                0i32
            } else {
                -1
            };
            write_guest_bytes(r, pid, arg, &next.to_le_bytes())?;
        }
        0xc120_5531 => {
            let spec = read_guest_bytes::<12>(r, pid, arg)?;
            if get(&spec, 0) != 0 || get(&spec, 8) != 0 {
                return Err(ENOENT);
            }
            if get(&spec, 4) != 0 {
                return Err(ENXIO);
            }
            pcm_info(r, pid, arg, r.audio.playback.is_none())?;
        }
        0x4004_5532 => {
            // PCM_PREFER_SUBDEVICE
            if !matches!(read_guest_u32(r, pid, arg)? as i32, -1 | 0) {
                return Err(ENXIO);
            }
        }
        0x8004_55d1 => write_guest_bytes(r, pid, arg, &[0; 4])?,
        _ => return Err(ENOTTY),
    }
    Ok(0)
}
