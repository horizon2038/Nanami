//! ALSA control and PCM playback descriptors on the native audio service.
//! The guest owns ordinary Linux open descriptions. Only this supervisor
//! owns the service capability and the short-lived sample window.
use super::*;
use crate::abi::SLOT_AUDIO_SERVICE;
use alloc::{collections::BTreeMap, vec::Vec};
use core::cell::OnceCell;
use nanami_client::audio;

#[path = "alsa/control.rs"]
mod control;
#[path = "alsa/params.rs"]
mod params;
#[path = "alsa/pcm.rs"]
mod pcm;
#[path = "alsa/ring.rs"]
mod ring;
#[path = "alsa/wait.rs"]
mod wait;
pub(super) use wait::{is_audio_io, park, readiness, retry};

struct Device {
    port: Word,
    profiles: Vec<audio::Profile>,
}

#[derive(Default)]
pub(crate) struct Card {
    device: OnceCell<Device>,
    next_id: Word,
    controls: BTreeMap<Word, control::Control>,
    playback: Option<pcm::Pcm>,
    // Retain the page object across munmap/remap for this HW_PARAMS
    // instance, including while with_playback has moved out the PCM.
    ring: Option<Word>,
    pub(super) deadline: Option<Word>,
}

fn available(runtime: &Runtime, pid: Word) -> bool {
    if !runtime
        .managed_process(pid)
        .is_some_and(|p| p.personality == crate::state::OsPersonality::Linux)
    {
        return false;
    }
    let card = &runtime.audio;
    if card.device.get().is_some() {
        return true;
    }
    // Probe only for a matching pathname or directory cookie. An early
    // miss must not permanently hide a service started later in boot.
    if nanami_client::registry::connect_service(audio::SERVICE, SLOT_AUDIO_SERVICE).is_err() {
        return false;
    }
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_AUDIO_SERVICE);
    let Ok(count) = audio::profile_count(port) else {
        return false;
    };
    let mut profiles = Vec::new();
    if count > 256 || profiles.try_reserve_exact(count).is_err() {
        return false;
    }
    for index in 0..count {
        let Ok(profile) = audio::profile(port, index) else {
            return false;
        };
        if profile.capacity >= 2 {
            profiles.push(profile);
        }
    }
    if profiles.is_empty() {
        return false;
    }
    card.device.set(Device { port, profiles }).is_ok()
}

pub(super) fn node(r: &Runtime, pid: Word, path: &[u8]) -> Option<VirtualNode> {
    use VirtualNode::*;
    let node = match path {
        b"/dev/snd" => DevSnd,
        b"/dev/snd/controlC0" => DevSndControl,
        b"/dev/snd/pcmC0D0p" => DevSndPlayback,
        b"/proc/asound" => ProcAsound,
        b"/proc/asound/cards" => ProcAsoundCards,
        b"/proc/asound/devices" => ProcAsoundDevices,
        b"/proc/asound/pcm" => ProcAsoundPcm,
        b"/proc/asound/version" => ProcAsoundVersion,
        b"/proc/asound/card0" => ProcAsoundCard,
        b"/proc/asound/card0/id" => ProcAsoundId,
        _ => return None,
    };
    available(r, pid).then_some(node)
}

pub(super) fn entry(
    r: &Runtime,
    pid: Word,
    directory: VirtualNode,
    index: usize,
    graphics: bool,
) -> Option<virtual_fs::DirectoryEntry> {
    use VirtualNode::*;
    let (name, node): (&'static [u8], _) = match (directory, index) {
        (Dev, i) if i == if graphics { 14 } else { 9 } => (b"snd", DevSnd),
        (DevSnd, 0) => (b"controlC0", DevSndControl),
        (DevSnd, 1) => (b"pcmC0D0p", DevSndPlayback),
        // PID zero is reserved. The following cookie starts at PID one.
        (Proc, virtual_fs::PROC_ROOT_ENTRIES) => (b"asound", ProcAsound),
        (ProcAsound, 0) => (b"cards", ProcAsoundCards),
        (ProcAsound, 1) => (b"devices", ProcAsoundDevices),
        (ProcAsound, 2) => (b"pcm", ProcAsoundPcm),
        (ProcAsound, 3) => (b"version", ProcAsoundVersion),
        (ProcAsound, 4) => (b"card0", ProcAsoundCard),
        (ProcAsoundCard, 0) => (b"id", ProcAsoundId),
        _ => return None,
    };
    available(r, pid).then_some(virtual_fs::DirectoryEntry { name, node })
}

pub(super) fn open(
    r: &mut Runtime,
    pid: Word,
    node: VirtualNode,
    flags: Word,
) -> Result<Word, i32> {
    if !available(r, pid) {
        return Err(ENODEV);
    }
    let playback = node == VirtualNode::DevSndPlayback;
    let status = flags & (LINUX_O_ACCMODE | LINUX_O_NONBLOCK);
    if status & LINUX_O_ACCMODE == LINUX_O_ACCMODE {
        return Err(EINVAL);
    }
    if playback {
        if flags & LINUX_O_ACCMODE == LINUX_O_RDONLY {
            return Err(EINVAL);
        }
        if r.audio.playback.is_some() {
            return Err(EBUSY);
        }
    }
    let resource = r.audio.next_id.checked_add(1).ok_or(EMFILE)?;
    let fd = r
        .allocate_linux_file(
            pid,
            LinuxFile {
                kind: LinuxFileKind::Audio,
                resource,
                posix_fd: node.id(),
                flags: if flags & LINUX_O_CLOEXEC != 0 {
                    LINUX_FD_CLOEXEC
                } else {
                    0
                },
                ..LinuxFile::EMPTY
            },
            0,
        )
        .ok_or(EMFILE)?;
    r.audio.next_id = resource;
    if playback {
        r.audio.playback = Some(pcm::Pcm::new(resource, status));
    } else {
        r.audio.controls.insert(
            resource,
            control::Control {
                status,
                subscribed: false,
            },
        );
    }
    Ok(fd)
}

pub(super) fn references_memory(r: &Runtime, id: Word) -> bool {
    r.audio.ring == Some(id)
}

// libasound probes the two control pages before HW_PARAMS. Use the
// SYNC_PTR fallback for both LP64 and time64 offsets.
pub(super) fn metadata_offset(offset: Word) -> bool {
    matches!(
        offset,
        0x8000_0000 | 0x8100_0000 | 0x8200_0000 | 0x8300_0000
    )
}

pub(super) fn map(
    r: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    offset: Word,
) -> Result<Word, i32> {
    if offset != 0 {
        return Err(ENODEV);
    }
    let pcm = r
        .audio
        .playback
        .as_ref()
        .filter(|p| p.id == file.resource)
        .ok_or(ENODEV)?;
    let limit = pcm.mapped_bytes()?;
    if flags & 3 != 1
        || prot & LINUX_PROT_EXEC != 0
        || bytes == 0
        || bytes > align_up_word(limit, LINUX_PAGE_SIZE)
    {
        return Err(EINVAL);
    }
    let id = match r.audio.ring {
        Some(id) => id,
        None => {
            let id = memfd::allocate_ring(r, limit)?;
            r.audio.ring = Some(id);
            id
        }
    };
    memfd::map_ring(r, pid, address, bytes, prot, flags, id)
}

fn playback(r: &Runtime, file: LinuxFile) -> bool {
    r.audio
        .playback
        .as_ref()
        .is_some_and(|p| p.id == file.resource)
}

pub(super) fn flags(r: &mut Runtime, file: LinuxFile, update: Option<Word>) -> Result<Word, i32> {
    let status = if let Some(p) = r.audio.playback.as_mut().filter(|p| p.id == file.resource) {
        &mut p.status
    } else {
        &mut r
            .audio
            .controls
            .get_mut(&file.resource)
            .ok_or(EBADF)?
            .status
    };
    if let Some(value) = update {
        *status = (*status & !LINUX_O_NONBLOCK) | (value & LINUX_O_NONBLOCK);
    }
    Ok(*status)
}

pub(super) fn release(r: &mut Runtime, file: LinuxFile) {
    if r.unix_sockets.references(file)
        || r.managed.iter().any(|process| {
            process.pid != 0
                && process
                    .files
                    .iter()
                    .any(|other| super::eventfd::same_file(*other, file))
        })
    {
        return;
    }
    if playback(r, file) {
        if let Some(mut p) = r.audio.playback.take() {
            let _ = p.free(r);
        }
        r.audio.deadline = None;
    } else {
        r.audio.controls.remove(&file.resource);
    }
    r.readiness_changes |= crate::state::readiness::READY_OBJECT;
}

fn with_playback<T>(
    r: &mut Runtime,
    file: LinuxFile,
    f: impl FnOnce(&mut Runtime, &mut pcm::Pcm) -> Result<T, i32>,
) -> Result<T, i32> {
    if !playback(r, file) {
        return Err(EBADF);
    }
    let mut pcm = r.audio.playback.take().ok_or(EBADF)?;
    let result = f(r, &mut pcm);
    r.audio.playback = Some(pcm);
    result
}

pub(super) fn write(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    buffer: Word,
    bytes: Word,
) -> Result<Word, i32> {
    with_playback(r, file, |r, p| p.write_bytes(r, pid, buffer, bytes))
}

pub(super) fn ioctl(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    request: Word,
    arg: Word,
) -> Result<Word, i32> {
    if file.posix_fd == VirtualNode::DevSndControl.id() {
        control::ioctl(r, pid, file.resource, request, arg)
    } else {
        with_playback(r, file, |r, p| p.ioctl(r, pid, request, arg))
    }
}

fn error(e: RequestError) -> i32 {
    match e {
        RequestError::Status(audio::BUSY) => EBUSY,
        RequestError::Status(audio::UNDERRUN) => EPIPE,
        other => map_request_error(other),
    }
}
