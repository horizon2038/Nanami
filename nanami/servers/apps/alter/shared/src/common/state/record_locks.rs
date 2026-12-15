//! Traditional fcntl locks belong to a files_struct. A fork receives a
//! different owner even when both FDs reference the same open description.
//! OFD locks use a separate owner domain and follow duplicated descriptions.
//! Only the Linux controller mutates this table, including on wakeup.
use super::Word;
use alloc::vec::Vec;

const EINVAL: i32 = 22;
const EDEADLK: i32 = 35;
const ENOLCK: i32 = 37;
const EOVERFLOW: i32 = 75;
const LIMIT: usize = 4096;
const EOF: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
    Unlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Files(Word),
    Description(Word),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    owner: Owner,
    pub pid: Word,
    pub inode: Word,
    pub kind: Kind,
    // Half-open. EOF includes the last representable off_t.
    pub first: u64,
    end: u64,
}

impl Record {
    pub fn new(
        owner: Word,
        pid: Word,
        inode: Word,
        kind: Kind,
        base: Word,
        start: i64,
        len: i64,
    ) -> Result<Self, i32> {
        let at = base as i128 + i128::from(start);
        let to = at + i128::from(len);
        if at < 0 || to < 0 {
            return Err(EINVAL);
        }
        if at >= i128::from(EOF) || to > i128::from(EOF) {
            return Err(EOVERFLOW);
        }
        Ok(Self {
            owner: Owner::Files(owner),
            pid,
            inode,
            kind,
            first: at.min(to) as u64,
            end: if len == 0 { EOF } else { at.max(to) as u64 },
        })
    }

    pub fn for_description(mut self, description: Word) -> Self {
        self.owner = Owner::Description(description);
        self.pid = Word::MAX; // GETLK reports -1 for an OFD conflict.
        self
    }

    pub fn linux_len(self) -> u64 {
        if self.end == EOF {
            0
        } else {
            self.end - self.first
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.inode == other.inode && self.first < other.end && other.first < self.end
    }

    fn conflicts(self, other: Self) -> bool {
        self.kind != Kind::Unlock
            && self.owner != other.owner
            && self.intersects(other)
            && (self.kind == Kind::Write || other.kind == Kind::Write)
    }
}

struct Pending {
    tid: Word,
    fd: Word,
    request: Record,
}

#[derive(Default)]
pub struct Table {
    held: Vec<Record>,
    waiting: Vec<Pending>,
    // Index by the controller's POSIX session FD, not a guest FD. Zero means
    // untracked. Ordinary opens need no allocation. Track from the first dup
    // (possibly before the first lock), including queued rights and mmap pins.
    descriptions: Vec<Word>,
    next_description: Word,
}

impl Table {
    fn slot(&mut self, fd: Word) -> Result<(), i32> {
        if fd >= LIMIT { return Err(ENOLCK); }
        if fd >= self.descriptions.len() {
            self.descriptions.try_reserve(fd + 1 - self.descriptions.len()).map_err(|_| ENOLCK)?;
            self.descriptions.resize(fd + 1, 0);
        }
        Ok(())
    }

    pub fn description(&mut self, fd: Word) -> Result<Word, i32> {
        self.slot(fd)?;
        if self.descriptions[fd] == 0 {
            self.next_description = self.next_description.checked_add(1).ok_or(ENOLCK)?;
            self.descriptions[fd] = self.next_description;
        }
        Ok(self.descriptions[fd])
    }

    pub fn duplicate(&mut self, old: Word, new: Word) -> Result<(), i32> {
        self.slot(new)?;
        let id = self.description(old)?;
        self.descriptions[new] = id;
        Ok(())
    }

    /// Called only after POSIX has actually released a reference. Closing a
    /// different open on the same inode never releases an OFD lock.
    pub fn dropped(&mut self, fd: Word) -> bool {
        let Some(slot) = self.descriptions.get_mut(fd) else { return false };
        let id = core::mem::take(slot);
        if id == 0 || self.descriptions.contains(&id) { return false; }
        self.release_owner(Owner::Description(id))
    }

    pub fn conflict(&self, request: Record) -> Option<Record> {
        self.held
            .iter()
            .copied()
            .filter(|lock| request.conflicts(*lock))
            .min_by_key(|lock| lock.first)
    }

    pub fn has_locks(&self, owner: Word) -> bool {
        self.held.iter().any(|lock| lock.owner == Owner::Files(owner))
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty() && self.waiting.is_empty()
    }

    /// Returns false on contention. Reserve before changing any lock: a
    /// conversion can split a range into two remnants plus the new lock.
    pub fn apply(&mut self, mut request: Record) -> Result<bool, i32> {
        if self.conflict(request).is_some() {
            return Ok(false);
        }
        let mut delta = isize::from(request.kind != Kind::Unlock);
        for old in &self.held {
            if old.owner != request.owner || old.inode != request.inode {
                continue;
            }
            if old.kind == request.kind && old.first <= request.end && request.first <= old.end {
                request.first = request.first.min(old.first);
                request.end = request.end.max(old.end);
                delta -= 1;
            } else if old.intersects(request) {
                delta +=
                    isize::from(old.first < request.first) + isize::from(old.end > request.end) - 1;
            }
        }
        if delta > 0 {
            if self.held.len() + delta as usize > LIMIT {
                return Err(ENOLCK);
            }
            self.held.try_reserve(delta as usize).map_err(|_| ENOLCK)?;
        }
        let mut right = None;
        self.held.retain_mut(|old| {
            if old.owner != request.owner || !old.intersects(request) {
                return true;
            }
            // Each owner's ranges are disjoint, so at most one can span
            // both ends. No allocation during the mutation pass.
            if old.first < request.first {
                if old.end > request.end {
                    right = Some(Record {
                        first: request.end,
                        ..*old
                    });
                }
                old.end = request.first;
                true
            } else if old.end > request.end {
                old.first = request.end;
                true
            } else {
                false
            }
        });
        if let Some(lock) = right {
            self.held.push(lock);
        }
        if request.kind != Kind::Unlock {
            self.held.push(request);
        }
        Ok(true)
    }

    /// Snapshot the normalized range once, before parking. Follow the
    /// blocking owners to reject cyclic waits, without recursion.
    pub fn wait(&mut self, tid: Word, fd: Word, request: Record) -> Result<(), i32> {
        if self.waiting.len() >= LIMIT {
            return Err(ENOLCK);
        }
        // Linux does not perform deadlock detection for OFD locks.
        if let Owner::Description(_) = request.owner {
            self.waiting.try_reserve(1).map_err(|_| ENOLCK)?;
            self.waiting.push(Pending { tid, fd, request });
            return Ok(());
        }
        let mut owners = Vec::new();
        owners
            .try_reserve(self.waiting.len() + 1)
            .map_err(|_| ENOLCK)?;
        owners.push(request.owner);
        let mut cursor = 0;
        while cursor < owners.len() {
            let owner = owners[cursor];
            cursor += 1;
            for pending in self
                .waiting
                .iter()
                .filter(|w| w.request.owner == owner)
                .map(|w| w.request)
                .chain((owner == request.owner).then_some(request))
            {
                for lock in self.held.iter().filter(|lock| pending.conflicts(**lock)) {
                    if let Owner::Description(_) = lock.owner { continue; }
                    if lock.owner == request.owner {
                        return Err(EDEADLK);
                    }
                    if !owners.contains(&lock.owner)
                        && self.waiting.iter().any(|w| w.request.owner == lock.owner)
                    {
                        owners.push(lock.owner);
                    }
                }
            }
        }
        self.waiting.try_reserve(1).map_err(|_| ENOLCK)?;
        self.waiting.push(Pending { tid, fd, request });
        Ok(())
    }

    pub fn pending(&self, tid: Word) -> Option<Record> {
        self.waiting
            .iter()
            .find(|w| w.tid == tid)
            .map(|w| w.request)
    }

    pub fn cancel(&mut self, tid: Word) {
        self.waiting.retain(|w| w.tid != tid);
    }

    /// Any close on this inode drops the owner's locks. Closing the
    /// particular FD used by a parked task invalidates that request as well.
    pub fn close(&mut self, owner: Word, fd: Word, inode: Word) -> bool {
        let before = self.held.len() + self.waiting.len();
        self.waiting
            .retain(|w| w.request.owner != Owner::Files(owner) || w.fd != fd);
        self.held
            .retain(|lock| lock.owner != Owner::Files(owner) || lock.inode != inode);
        self.held.len() + self.waiting.len() != before
    }

    pub fn release(&mut self, owner: Word) -> bool {
        self.release_owner(Owner::Files(owner))
    }

    fn release_owner(&mut self, owner: Owner) -> bool {
        let before = self.held.len() + self.waiting.len();
        self.held.retain(|lock| lock.owner != owner);
        self.waiting.retain(|w| w.request.owner != owner);
        before != self.held.len() + self.waiting.len()
    }
}
