//! Control-plane objects live on the provider's service loop. The hot paths
//! use indexed lookups. No global lock, process scan or waiter polling.
extern crate alloc;
use self::alloc::vec::Vec;
use super::{resource::*, Backend, RequestError, Word, MAX_BUFFER_BYTES, MAX_TOTAL_BYTES};
use core::sync::atomic::{fence, Ordering};
use nanami_runtime::{
    ipc, request_mapping_release, request_mapping_share, request_memory_create,
    request_notification_port_copy,
};
use RequestError::{InvalidArgument as Invalid, Unsupported as Full};

const SESSIONS: usize = 16;
const PER_OWNER: usize = 4;
const HANDLES: usize = 64;
const OBJECTS: usize = 256;
// All display providers reserve this range for timeline notification aliases.
const NOTIFY_BASE: Word = 64;
const DENIED: RequestError = RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED);
type Reply = Result<(Word, Word), RequestError>;

fn index(id: Word) -> usize {
    id as u32 as usize
}

fn vacant<T>(table: &mut Vec<Option<T>>, limit: usize) -> Result<usize, RequestError> {
    if let Some(i) = table.iter().position(Option::is_none) {
        return Ok(i);
    }
    if table.len() >= limit {
        return Err(Full);
    }
    table.try_reserve(1).map_err(|_| Full)?;
    table.push(None);
    Ok(table.len() - 1)
}

// Backing indices never leave the provider. Each handle, image, mapping and
// export owns one reference. Import moves a reference, without a copy.
struct Object {
    refs: usize,
    creator: Word,
    storage: Storage,
}

enum Storage {
    Ram { local: Word, bytes: Word },
    Timeline { value: Word, waiters: u16 },
}

#[derive(Clone, Copy)]
enum View {
    Buffer,
    Image(ImageDescriptor),
    Sync,
}

#[derive(Clone, Copy)]
enum Kind {
    Handle,
    Export(Word),
    Channel { peer: Word, descriptor: Word },
    Mapping,
}

#[derive(Clone, Copy)]
struct Entry {
    id: Word,
    object: usize,
    rights: Word,
    view: View,
    kind: Kind,
}

impl Entry {
    fn require(self, rights: Word) -> Result<(), RequestError> {
        if self.rights & rights != rights {
            return Err(DENIED);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Waiter {
    handle: Word,
    object: usize,
    value: Word,
    slot: Word,
}

#[derive(Default)]
struct Session {
    id: Word,
    owner: Word,
    entries: Vec<Option<Entry>>,
    waiter: Option<Waiter>,
}

impl Session {
    fn entry(&self, id: Word) -> Result<Entry, RequestError> {
        self.entries
            .get(index(id))
            .copied()
            .flatten()
            .filter(|e| e.id == id)
            .ok_or(Invalid)
    }
    fn handle(&self, id: Word) -> Result<Entry, RequestError> {
        let entry = self.entry(id)?;
        matches!(entry.kind, Kind::Handle | Kind::Channel { .. })
            .then_some(entry)
            .ok_or(Invalid)
    }
}

#[derive(Default)]
pub(super) struct Resources {
    sessions: [Session; SESSIONS],
    objects: Vec<Option<Object>>,
    generation: u32,
    bytes: Word,
}

impl Resources {
    fn name(&mut self, slot: usize) -> Result<Word, RequestError> {
        // Fail closed at exhaustion. Even a different session reusing a table
        // slot cannot make an old name valid again.
        self.generation = self.generation.checked_add(1).ok_or(Full)?;
        Ok((self.generation as Word) << 32 | slot)
    }

    fn session(&self, id: Word) -> Result<usize, RequestError> {
        let slot = index(id);
        self.sessions
            .get(slot)
            .filter(|s| s.id == id && id != 0)
            .map(|_| slot)
            .ok_or(Invalid)
    }

    fn open(&mut self, owner: Word, backend: &mut impl Backend) -> Reply {
        if self.sessions.iter().filter(|s| s.owner == owner).count() >= PER_OWNER {
            return Err(Full);
        }
        if self.sessions.iter().all(|s| s.id != 0) {
            self.collect(backend);
        }
        let slot = self.sessions.iter().position(|s| s.id == 0).ok_or(Full)?;
        let id = self.name(slot)?;
        self.sessions[slot] = Session {
            id,
            owner,
            ..Session::default()
        };
        Ok((id, HANDLES))
    }

    fn collect(&mut self, backend: &mut impl Backend) {
        for slot in 0..SESSIONS {
            let owner = self.sessions[slot].owner;
            if owner != 0 && matches!(backend.owner_alive(owner), Ok(false)) {
                let _ = self.close(slot);
            }
        }
    }

    fn reserve(&mut self, slot: usize) -> Result<Word, RequestError> {
        let i = vacant(&mut self.sessions[slot].entries, HANDLES)?;
        self.name(i)
    }

    fn install(&mut self, slot: usize, entry: Entry) {
        self.sessions[slot].entries[index(entry.id)] = Some(entry);
    }

    fn object(&self, i: usize) -> &Storage {
        &self.objects[i].as_ref().unwrap().storage
    }

    fn timeline(&mut self, i: usize) -> Result<(&mut Word, &mut u16), RequestError> {
        match &mut self.objects[i].as_mut().unwrap().storage {
            Storage::Timeline { value, waiters } => Ok((value, waiters)),
            _ => Err(Invalid),
        }
    }

    fn ram(&self, entry: Entry) -> Result<(Word, Word), RequestError> {
        match *self.object(entry.object) {
            Storage::Ram { local, bytes } => Ok((local, bytes)),
            _ => Err(Invalid),
        }
    }

    fn create(
        &mut self,
        slot: usize,
        sync: bool,
        arg: Word,
        rights: Word,
        backend: &mut impl Backend,
    ) -> Reply {
        let allowed = if sync { SYNC_RIGHTS } else { BUFFER_RIGHTS };
        if rights == 0 || rights & !allowed != 0 {
            return Err(Invalid);
        }
        let bytes = if sync {
            0
        } else {
            allocation_size(arg).ok_or(Invalid)?
        };
        let owner = self.sessions[slot].owner;
        if self.bytes + bytes > MAX_TOTAL_BYTES
            || (self.objects.len() == OBJECTS && self.objects.iter().all(Option::is_some))
        {
            self.collect(backend);
        }
        if self.bytes + bytes > MAX_TOTAL_BYTES {
            return Err(Full);
        }
        let mut charged = 0;
        let mut count = 0;
        for object in self.objects.iter().flatten().filter(|o| o.creator == owner) {
            count += 1;
            if let Storage::Ram { bytes, .. } = object.storage {
                charged += bytes;
            }
        }
        if charged + bytes > MAX_BUFFER_BYTES || count >= HANDLES {
            return Err(Full);
        }
        let id = self.reserve(slot)?;
        let object = vacant(&mut self.objects, OBJECTS)?;
        let (storage, view) = if sync {
            (
                Storage::Timeline {
                    value: arg,
                    waiters: 0,
                },
                View::Sync,
            )
        } else {
            let local = request_memory_create(bytes)?;
            self.bytes += bytes;
            (Storage::Ram { local, bytes }, View::Buffer)
        };
        self.objects[object] = Some(Object {
            refs: 1,
            creator: owner,
            storage,
        });
        self.install(
            slot,
            Entry {
                id,
                object,
                rights,
                view,
                kind: Kind::Handle,
            },
        );
        Ok((id, bytes))
    }

    fn retain(&mut self, slot: usize, entry: Entry) {
        self.objects[entry.object].as_mut().unwrap().refs += 1;
        self.install(slot, entry);
    }

    fn cancel(&mut self, slot: usize) {
        if let Some(wait) = self.sessions[slot].waiter.take() {
            let (_, mask) = self.timeline(wait.object).unwrap();
            *mask &= !(1 << slot);
        }
    }

    fn drop_entry(&mut self, slot: usize, i: usize) -> Result<(), RequestError> {
        let entry = self.sessions[slot].entries[i].take().unwrap();
        if self.sessions[slot]
            .waiter
            .is_some_and(|w| w.handle == entry.id)
        {
            self.cancel(slot);
        }
        let obj = self.objects[entry.object].as_mut().unwrap();
        obj.refs -= 1;
        if obj.refs == 0 {
            if let Storage::Ram { local, bytes } = obj.storage {
                // Ambiguous releases leave a charged, unreachable object.
                request_mapping_release(local, bytes)?;
                self.bytes -= bytes;
            }
            self.objects[entry.object] = None;
        }
        Ok(())
    }

    fn close(&mut self, slot: usize) -> Reply {
        let id = self.sessions[slot].id;
        let mut result = Ok((0, 0));
        // Discard outgoing grants and incoming escrow for the retired name.
        // Already imported resources belong to their new session.
        for s in 0..SESSIONS {
            for i in 0..self.sessions[s].entries.len() {
                if self.sessions[s].entries[i].is_some_and(|e| {
                    s == slot || matches!(e.kind, Kind::Export(target) if target == id)
                }) {
                    if let Err(error) = self.drop_entry(s, i) {
                        result = Err(error);
                    }
                }
            }
        }
        self.sessions[slot] = Session::default();
        result
    }

    fn wait(&mut self, slot: usize, e: Entry, target: Word, source: Word) -> Reply {
        e.require(WAIT)?;
        let (value, _) = self.timeline(e.object)?;
        let current = *value;
        if current >= target {
            fence(Ordering::Acquire);
            return Ok((current, 1));
        }
        if source == 0 || self.sessions[slot].waiter.is_some() {
            return Err(Invalid);
        }
        request_notification_port_copy(
            self.sessions[slot].owner,
            source,
            NOTIFY_BASE + slot,
            SYNC_NOTIFICATION,
        )?;
        self.sessions[slot].waiter = Some(Waiter {
            handle: e.id,
            object: e.object,
            value: target,
            slot: source,
        });
        let (_, mask) = self.timeline(e.object)?;
        *mask |= 1 << slot;
        Ok((current, 0))
    }

    fn signal(&mut self, e: Entry, next: Word) -> Reply {
        e.require(SIGNAL)?;
        let (value, waiters) = self.timeline(e.object)?;
        if next <= *value {
            return Err(Invalid);
        }
        fence(Ordering::Release);
        *value = next;
        let mut pending = *waiters;
        let mut result = Ok((next, 0));
        while pending != 0 {
            let slot = pending.trailing_zeros() as usize;
            pending &= pending - 1;
            if self.sessions[slot].waiter.is_some_and(|w| w.value <= next) {
                let port = ipc::process_slot_descriptor(NOTIFY_BASE + slot);
                match ipc::notification_notify(port) {
                    Ok(()) => self.cancel(slot),
                    Err(error) => result = Err(error),
                }
            }
        }
        result
    }

    pub(super) fn request(
        &mut self,
        owner: Word,
        code: Word,
        args: [Word; 4],
        backend: &mut impl Backend,
    ) -> Reply {
        let [session, a, b, c] = args;
        match code {
            GET_PROTOCOL_INFO | OPEN_SESSION => {
                if [a, b, c] != [0; 3] {
                    return Err(Invalid);
                }
                if session != VERSION {
                    return Err(RequestError::Unsupported);
                }
                return if code == GET_PROTOCOL_INFO {
                    Ok((VERSION, FEATURES))
                } else {
                    self.open(owner, backend)
                };
            }
            _ => {}
        }
        let slot = self.session(session)?;
        if self.sessions[slot].owner != owner {
            return Err(DENIED);
        }
        match code {
            CLOSE_SESSION if [a, b, c] == [0; 3] => {
                if self.sessions[slot]
                    .entries
                    .iter()
                    .flatten()
                    .any(|e| matches!(e.kind, Kind::Mapping))
                {
                    return Err(Invalid);
                }
                self.close(slot)
            }
            CREATE_RESOURCE | CREATE_SYNC if c == 0 => {
                self.create(slot, code == CREATE_SYNC, a, b, backend)
            }
            RELEASE_RESOURCE | UNMAP_RESOURCE if b == 0 && c == 0 => {
                let e = self.sessions[slot].entry(a)?;
                if matches!(e.kind, Kind::Mapping) != (code == UNMAP_RESOURCE) {
                    return Err(Invalid);
                }
                self.drop_entry(slot, index(a))?;
                Ok((0, 0))
            }
            CREATE_CHANNEL if c == 0 && a != 0 && a != owner => {
                let descriptor = super::channel::Descriptor::decode(b).ok_or(Invalid)?;
                let bytes = descriptor.layout(1).ok_or(Invalid)?.bytes;
                // Exactly one outstanding offer per source session and peer.
                // It is consumed on accept or cancelled on handle release.
                if self.sessions[slot]
                    .entries
                    .iter()
                    .flatten()
                    .any(|entry| matches!(entry.kind, Kind::Channel { peer, .. } if peer == a))
                {
                    return Err(Invalid);
                }
                let (id, size) = self.create(slot, false, bytes, CPU_MAPPING, backend)?;
                let mut entry = self.sessions[slot].handle(id)?;
                entry.kind = Kind::Channel {
                    peer: a,
                    descriptor: b,
                };
                self.install(slot, entry);
                Ok((id, size))
            }
            ACCEPT_CHANNEL => {
                let from = self.session(a)?;
                if self.sessions[from].owner != b {
                    return Err(DENIED);
                }
                let mut entry = self.sessions[from]
                    .entries
                    .iter()
                    .flatten()
                    .find(|entry| {
                        matches!(entry.kind, Kind::Channel { peer, descriptor }
                        if peer == owner && descriptor == c)
                    })
                    .copied()
                    .ok_or(DENIED)?;
                let (_, size) = self.ram(entry)?;
                let id = self.reserve(slot)?;
                entry.kind = Kind::Handle;
                self.install(from, entry);
                self.retain(slot, Entry { id, ..entry });
                Ok((id, size))
            }
            EXPORT_RESOURCE => {
                let e = self.sessions[slot].handle(a)?;
                if self.session(b)? == slot || c == 0 {
                    return Err(Invalid);
                }
                e.require(SHARE | c)?;
                let id = self.reserve(slot)?;
                self.retain(
                    slot,
                    Entry {
                        id,
                        kind: Kind::Export(b),
                        rights: c,
                        ..e
                    },
                );
                Ok((id, 0))
            }
            IMPORT_RESOURCE | IMPORT_FROM if (code == IMPORT_RESOURCE) == (c == 0) => {
                let from = self.session(a)?;
                if code == IMPORT_FROM && self.sessions[from].owner != c {
                    return Err(DENIED);
                }
                let e = self.sessions[from].entry(b)?;
                if !matches!(e.kind, Kind::Export(target) if target == session) {
                    return Err(DENIED);
                }
                let id = self.reserve(slot)?;
                self.sessions[from].entries[index(b)] = None;
                self.install(
                    slot,
                    Entry {
                        id,
                        kind: Kind::Handle,
                        ..e
                    },
                );
                Ok((id, e.rights))
            }
            MAP_RESOURCE if c == 0 => {
                let e = self.sessions[slot].handle(a)?;
                // Alpha shares a complete RW allocation. Never widen a
                // read-only grant or map a subrange as a full allocation.
                e.require(CPU_MAPPING)?;
                let (local, bytes) = self.ram(e)?;
                if b != bytes {
                    return Err(Invalid);
                }
                let id = self.reserve(slot)?;
                let address = request_mapping_share(owner, local, bytes)?;
                self.retain(
                    slot,
                    Entry {
                        id,
                        kind: Kind::Mapping,
                        ..e
                    },
                );
                Ok((id, address))
            }
            CREATE_IMAGE | CREATE_PACKED_IMAGE | CREATE_MAPPED_IMAGE => {
                let e = self.sessions[slot].handle(a)?;
                if !matches!(e.view, View::Buffer) {
                    return Err(Invalid);
                }
                if e.rights & (READ | WRITE) == 0 {
                    return Err(DENIED);
                }
                let (_, bytes) = self.ram(e)?;
                let descriptor = ImageDescriptor::decode(b, c, bytes).ok_or(Invalid)?;
                let rights = if code != CREATE_IMAGE {
                    e.require(CPU_MAPPING)?;
                    let expected = if code == CREATE_PACKED_IMAGE {
                        descriptor.packed_bytes()
                    } else {
                        descriptor.mapped_bytes()
                    };
                    if expected != Some(bytes) {
                        return Err(Invalid);
                    }
                    e.rights & BUFFER_RIGHTS
                } else {
                    e.rights & IMAGE_RIGHTS
                };
                let id = self.reserve(slot)?;
                self.retain(
                    slot,
                    Entry {
                        id,
                        view: View::Image(descriptor),
                        rights,
                        ..e
                    },
                );
                Ok((id, 0))
            }
            QUERY_RESOURCE if c == 0 => {
                let e = self.sessions[slot].handle(a)?;
                match (b, e.view) {
                    (0, View::Buffer) => Ok((SYSTEM_RAM, e.rights)),
                    (0, View::Image(_)) => Ok((LINEAR_IMAGE, e.rights)),
                    (0, View::Sync) => Ok((TIMELINE, e.rights)),
                    (1, View::Buffer) => Ok((self.ram(e)?.1, 0)),
                    (1, View::Image(desc)) => desc.words().ok_or(Invalid),
                    _ => Err(Invalid),
                }
            }
            QUERY_SYNC if b == 0 && c == 0 => {
                let e = self.sessions[slot].handle(a)?;
                e.require(WAIT)?;
                let (value, _) = self.timeline(e.object)?;
                fence(Ordering::Acquire);
                Ok((*value, 0))
            }
            WAIT_SYNC => self.wait(slot, self.sessions[slot].handle(a)?, b, c),
            SIGNAL_SYNC if c == 0 => self.signal(self.sessions[slot].handle(a)?, b),
            CANCEL_WAIT if c == 0 => {
                if self.sessions[slot]
                    .waiter
                    .is_some_and(|w| w.handle != a || w.slot != b)
                {
                    return Err(Invalid);
                }
                self.cancel(slot);
                Ok((0, 0))
            }
            _ => Err(Invalid),
        }
    }
}
