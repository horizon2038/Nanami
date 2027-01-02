//! Filesystem-owned watches see mutations from every client, not just Linux.
use super::path_walk::Error;
use super::*;
use alloc::vec::Vec;
use nanami_client::vfs::watch::*;

struct Stream {
    pid: Word,
    queue: Option<Queue>,
    notification: Word,
    peer: Word,
}
struct Watch {
    pid: Word,
    inode: u32,
    cookie: u64,
    mask: u32,
}
struct Location {
    parent: u32,
    name: Vec<u8>,
    writable: bool,
    unlinked: bool,
}
pub(super) struct State {
    streams: Vec<Stream>,
    watches: Vec<Watch>,
    // Indexed by the VFS handle. Some opens (e.g. a bound socket) have
    // no name. Keep location tracking live even without current watches,
    // since procfs and watches installed after open also use these names.
    locations: Vec<Option<Location>>,
    serial: u32,
}
impl State {
    /// The specific directory entry used to open this handle follows
    /// rename. Never switch a deleted entry to an unrelated hard link.
    pub(super) fn linked_name(&self, handle: usize) -> Option<(u32, Vec<u8>)> {
        let entry = self.locations.get(handle)?.as_ref()?;
        if entry.unlinked || entry.parent == 0 || entry.name.is_empty() {
            return None;
        }
        Some((entry.parent, entry.name.clone()))
    }

    pub(super) fn new() -> Self {
        Self {
            streams: Vec::new(),
            watches: Vec::new(),
            locations: Vec::new(),
            serial: 0,
        }
    }
    pub(super) fn reserve_handle(&mut self, handle: usize) -> Option<()> {
        if handle >= self.locations.len() {
            self.locations.try_reserve(handle + 1 - self.locations.len()).ok()?;
        }
        Some(())
    }
    fn send(&self, pid: Word, event: Event) {
        if let Some(stream) = self.streams.iter().find(|stream| stream.pid == pid) {
            if let Some(queue) = stream.queue {
                queue.push(event);
                let _ = nanami_runtime::ipc::notification_notify(stream.notification);
            }
        }
    }
    pub(super) fn emit(&mut self, inode: u32, mask: u32, cookie: u32, name: &[u8]) {
        let mut index = 0;
        while index < self.watches.len() {
            let watch = &self.watches[index];
            if mask & EXCL_UNLINK != 0 && watch.mask & EXCL_UNLINK != 0 {
                index += 1;
                continue;
            }
            let automatic = mask & (IGNORED | DELETE_SELF) != 0;
            if watch.inode != inode || (!automatic && watch.mask & mask & EVENTS == 0) {
                index += 1;
                continue;
            }
            let mut event = Event {
                watch: watch.cookie,
                mask: mask & !EXCL_UNLINK,
                cookie,
                ..Event::EMPTY
            };
            event.name_len = name.len().min(event.name.len() - 1);
            event.name[..event.name_len].copy_from_slice(&name[..event.name_len]);
            if mask & DELETE_SELF == 0 || watch.mask & DELETE_SELF != 0 {
                self.send(watch.pid, event);
            }
            if automatic || watch.mask & ONESHOT != 0 {
                let watch = self.watches.remove(index);
                if mask & IGNORED == 0 {
                    self.send(
                        watch.pid,
                        Event {
                            watch: watch.cookie,
                            mask: IGNORED,
                            ..Event::EMPTY
                        },
                    );
                }
            } else {
                index += 1;
            }
        }
    }
    pub(super) fn next_move(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.serial
    }
    pub(super) fn unlink(&mut self, parent: u32, name: &[u8]) {
        for location in self.locations.iter_mut().flatten() {
            if location.parent == parent && location.name == name {
                location.unlinked = true;
            }
        }
    }
    pub(super) fn moved(&mut self, parent: u32, name: &[u8], target: u32, new_name: &[u8]) {
        self.unlink(target, new_name);
        for location in self.locations.iter_mut().flatten() {
            if !location.unlinked && location.parent == parent && location.name == name {
                location.parent = target;
                location.name.clear();
                location.name.extend_from_slice(new_name);
            }
        }
    }
}

pub(super) fn handle(runtime: &mut Ext2Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let result = (|| {
        let state = &mut runtime.watches;
        if request.code == ATTACH {
            let index = if let Some(index) = state
                .streams
                .iter()
                .position(|stream| stream.pid == request.identifier)
            {
                index
            } else {
                if state.streams.len() >= MAX_SESSIONS {
                    return Err(Error::NoSpace);
                }
                const NOTIFICATION_BASE: Word = 32;
                let slot = NOTIFICATION_BASE + state.streams.len();
                nanami_runtime::request_notification_port_copy(
                    request.identifier,
                    request.arg0,
                    slot,
                    NOTIFICATION,
                )
                .map_err(|_| Error::Invalid)?;
                // Retain the copied capability on allocation failure, so retry
                // never copies over an occupied slot or leaks another slot.
                state.streams.push(Stream {
                    pid: request.identifier,
                    queue: None,
                    notification: nanami_runtime::ipc::process_slot_descriptor(slot),
                    peer: 0,
                });
                state.streams.len() - 1
            };
            if state.streams[index].queue.is_none() {
                let (local, peer) =
                    nanami_runtime::request_shared_memory(request.identifier, BYTES)
                        .map_err(|_| Error::Io)?;
                let queue = unsafe { Queue::new(local) };
                unsafe {
                    queue.init();
                }
                state.streams[index].queue = Some(queue);
                state.streams[index].peer = peer;
            }
            return Ok((state.streams[index].peer, BYTES));
        }
        if !state
            .streams
            .iter()
            .any(|stream| stream.pid == request.identifier)
        {
            return Err(Error::Invalid);
        }
        if request.code == REMOVE {
            if let Some(index) = state.watches.iter().position(|watch| {
                watch.pid == request.identifier && watch.cookie == request.arg0 as u64
            }) {
                let watch = state.watches.remove(index);
                state.send(
                    watch.pid,
                    Event {
                        watch: watch.cookie,
                        mask: IGNORED,
                        ..Event::EMPTY
                    },
                );
                return Ok((0, 0));
            }
            return Err(Error::Invalid);
        }
        let session = find_session(runtime, request.identifier).ok_or(Error::Invalid)?;
        let inode =
            lookup_path(runtime, session, request.arg0, request.arg1).ok_or(Error::Missing)?;
        let mask = request.arg3 as u32;
        if mask & ACCESS != 0 {
            return Err(Error::Unsupported);
        }
        let is_dir =
            read_inode(runtime, inode).map_err(|_| Error::Io)?.mode & EXT2_S_IFMT == EXT2_S_IFDIR;
        if mask & ONLYDIR != 0 && !is_dir {
            return Err(Error::NotDirectory);
        }
        let state = &mut runtime.watches;
        if let Some(watch) = state.watches.iter_mut().find(|watch| {
            watch.pid == request.identifier
                && watch.inode == inode
                && watch.cookie >> 32 == request.arg2 as u64 >> 32
        }) {
            if mask & MASK_CREATE != 0 {
                return Ok((watch.cookie as Word, 1));
            }
            if mask & MASK_ADD != 0 {
                watch.mask |= mask;
            } else {
                watch.mask = mask;
            }
            return Ok((watch.cookie as Word, 0));
        }
        if state.watches.len() >= WATCH_LIMIT {
            return Err(Error::NoSpace);
        }
        state.watches.push(Watch {
            pid: request.identifier,
            inode,
            cookie: request.arg2 as u64,
            mask,
        });
        Ok((request.arg2, 0))
    })();
    match result {
        Ok((first, second)) => (nanami_runtime::OS_RESPONSE_OK, first, second),
        Err(error) => (
            nanami_client::vfs::VFS_PATH_RESPONSE_ERROR,
            super::namespace::error_code(error),
            0,
        ),
    }
}

pub(super) fn opened(
    runtime: &mut Ext2Runtime,
    handle: usize,
    parent: u32,
    name: &[u8],
    writable: bool,
) {
    let locations = &mut runtime.watches.locations;
    if locations.len() <= handle {
        // vacant_handle reserved capacity before creating or truncating.
        locations.resize_with(handle + 1, || None);
    }
    locations[handle] = Some(Location {
        parent,
        name: name.to_vec(),
        writable,
        unlinked: false,
    });
    file_event(runtime, handle, OPEN);
}

pub(super) fn file_event(runtime: &mut Ext2Runtime, handle: usize, mask: u32) {
    if runtime.watches.watches.is_empty() {
        return;
    }
    let file = runtime.handles[handle];
    let mask = mask
        | if file.mode & EXT2_S_IFMT == EXT2_S_IFDIR {
            ISDIR
        } else {
            0
        };
    runtime.watches.emit(file.inode, mask, 0, &[]);
    // Temporarily detach the name while emit mutates the watch list.
    // An event never opens or closes another handle.
    if let Some(location) = runtime.watches.locations.get_mut(handle).and_then(Option::take) {
        runtime.watches.emit(
            location.parent,
            mask | if location.unlinked { EXCL_UNLINK } else { 0 },
            0,
            &location.name,
        );
        runtime.watches.locations[handle] = Some(location);
    }
}

pub(super) fn closed(runtime: &mut Ext2Runtime, handle: usize) {
    let writable = runtime.watches.locations.get(handle)
        .and_then(Option::as_ref).is_some_and(|location| location.writable);
    file_event(runtime, handle, if writable { CLOSE_WRITE } else { CLOSE_READ });
    let locations = &mut runtime.watches.locations;
    if let Some(entry) = locations.get_mut(handle) {
        *entry = None;
        // A transient high handle need not slow down later rename and unlink.
        while locations.last().is_some_and(Option::is_none) {
            locations.pop();
        }
    }
}

pub(super) fn opened_path(
    runtime: &mut Ext2Runtime,
    handle: usize,
    session: ClientSession,
    offset: usize,
    bytes: usize,
    writable: bool,
) {
    if let Some((parent, name, bytes)) = lookup_parent_path(runtime, session, offset, bytes) {
        let name = unsafe { core::slice::from_raw_parts(name, bytes) };
        opened(runtime, handle, parent, name, writable);
    } else {
        opened(runtime, handle, 0, &[], writable);
    }
}
