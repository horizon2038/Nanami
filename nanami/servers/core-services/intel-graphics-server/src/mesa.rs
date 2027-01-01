//! Private in-process operations for a resident Mesa device. Only the
//! trusted producer may obtain the CPU pointer of an allocation. There is
//! no wire representation or ioctl entry point for any of these methods.
extern crate alloc;

use crate::{
    exec::{Completion, Context, DriverMapping, Engine, ExecBuffer, Outcome},
    gen9::PAGE_BYTES,
};
use alloc::{collections::BTreeMap, rc::Rc};
use nanami_runtime::{RequestError, Word};

#[path = "mesa/abi.rs"]
pub mod abi;
#[path = "mesa/system.rs"]
pub mod system;

/// Grants stay mapped for reuse until the device exits. Reserve 128 MiB
/// for display buffers and 256 MiB for Mesa, page tables and CPU mappings.
/// On smaller heaps retain the equal split. The shared pool includes the
/// driver's internal allocations and never exceeds a quarter of free RAM.
pub fn render_budget(heap_bytes: Word, free_bytes: Word) -> Result<Word, RequestError> {
    const SERVER_RESERVE: Word = (128 + 256) << 20;
    let pool = (heap_bytes / 2).max(heap_bytes.saturating_sub(SERVER_RESERVE));
    let available = pool.min(free_bytes / 4);
    let bytes = available - available % (2 * PAGE_BYTES);
    if bytes == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(bytes)
}

struct Alias {
    mapping: DriverMapping,
    refs: Word,
}

/// A whole allocation selected by the private renderer. These
/// references never cross IPC. The supervisor sees only a resource number.
#[derive(Clone)]
pub struct Grant {
    pin: Rc<crate::exec::DriverPin>,
    home: Rc<()>,
    bytes: Word,
    memory_types: u32,
}

/// One instance per VM. A live CPU mapping pins its BO across GEM close.
/// Handles never wrap or refer to a later allocation in the same VM.
pub struct Resident<E> {
    context: Context<E>,
    accounts: Accounts,
    home: Rc<()>,
    limit: Word,
    imports: Word,
}

#[derive(Default)]
struct Accounts {
    next_bo: u32,
    next_sync: u32,
    aliases: BTreeMap<u32, Alias>,
    grants: BTreeMap<u32, Grant>,
    // Multiple overlapping maps can have the same base and different sizes.
    ranges: BTreeMap<(Word, Word), (u32, Word)>,
    mapped: Word,
    syncs: Word,
}

/// All private names and pins for one resident Venus producer. The
/// shared DMA quota and a failed engine remain device-wide.
#[derive(Default)]
pub struct Client {
    handles: crate::exec::Handles,
    accounts: Accounts,
    home: Option<Rc<()>>,
}

impl Accounts {
    fn empty(&self) -> bool {
        self.aliases.is_empty() && self.ranges.is_empty() && self.grants.is_empty()
            && self.mapped == 0 && self.syncs == 0
    }
}

impl Client {
    pub fn aborted(&self) -> bool {
        self.handles.aborted
    }

    pub fn drained(&self) -> bool {
        self.handles.empty() && self.accounts.empty()
    }
}

impl<E: Engine> Resident<E> {
    pub fn new(id: u32, budget: Word, engine: E) -> Self {
        Self {
            context: Context::new(id, budget, engine),
            accounts: Accounts::default(),
            home: Rc::default(),
            limit: budget / PAGE_BYTES,
            imports: 0,
        }
    }

    pub(super) fn engine(&mut self) -> &mut E {
        &mut self.context.engine
    }

    pub fn buffer_memory(&self) -> Option<nanami_uapi::gpu::renderer::BufferMemory> {
        self.context.buffer_memory()
    }

    pub fn lost(&self) -> bool {
        self.context.lost()
    }

    pub fn usage(&self, client: &Client) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        if client.home.as_ref().is_some_and(|owner| !Rc::ptr_eq(owner, &self.home)) {
            return None;
        }
        self.context.usage(&client.handles)
    }

    pub fn imported_allocations(&self) -> Word {
        self.imports
    }

    pub fn drained(&self) -> bool {
        self.home_drained() && Rc::strong_count(&self.home) == 1
    }

    /// The trusted producer must release all of its objects even if
    /// other sessions still have mappings in this pool.
    pub(super) fn home_drained(&self) -> bool {
        !self.context.lost() && !self.context.handles.aborted
            && self.context.empty() && self.accounts.empty()
    }

    pub(super) fn quarantine(&mut self) {
        self.context.quarantine();
    }

    /// The freestanding ICD calls back synchronously with this exclusive
    /// borrow. Exchange only table roots, never BO contents or page lists.
    pub fn with_client<T>(&mut self, client: &mut Client, run: impl FnOnce(&mut Self) -> T) -> Result<T, RequestError> {
        if client.home.as_ref().is_some_and(|owner| !Rc::ptr_eq(owner, &self.home)) {
            return Err(RequestError::InvalidArgument);
        }
        let swap = |vm: &mut Self, other: &mut Client| {
            core::mem::swap(&mut vm.context.handles, &mut other.handles);
            core::mem::swap(&mut vm.accounts, &mut other.accounts);
        };
        swap(self, client);
        let value = run(self);
        swap(self, client);
        if client.drained() {
            client.home = None;
        } else if client.home.is_none() {
            client.home = Some(self.home.clone());
        }
        Ok(value)
    }

    pub fn create(&mut self, size: Word) -> Result<(u32, Word), RequestError> {
        let bytes = size
            .checked_next_multiple_of(PAGE_BYTES)
            .filter(|&n| n > 0 && n <= isize::MAX as Word)
            .ok_or(RequestError::InvalidArgument)?;
        let handle = self.accounts
            .next_bo
            .checked_add(1)
            .ok_or(RequestError::Unsupported)?;
        self.context.allocate(handle, bytes)?;
        self.accounts.next_bo = handle;
        Ok((handle, bytes))
    }

    // Small driver-generated batches use a scoped view. Write back just
    // the modified range, without creating a persistent ICD alias.
    pub fn upload(&mut self, handle: u32, offset: Word, bytes: &[u8]) -> Result<(), RequestError> {
        let mapping = self.context.map(handle)?;
        self.context.write(&mapping, offset, bytes.len(), |out| {
            out.copy_from_slice(bytes)
        })
    }

    pub fn close(&mut self, handle: u32) -> Result<(), RequestError> {
        self.context.close(handle)
    }

    /// # Safety
    /// Serialize access to the same allocation and discard the pointer
    /// before unmap, device loss or destruction of this resident context.
    /// Neither the host nor the GPU can access an in-flight write concurrently.
    pub unsafe fn map(
        &mut self,
        handle: u32,
        offset: Word,
        bytes: Word,
    ) -> Result<*mut u8, RequestError> {
        let capacity = self.context.buffer_bytes(handle)?;
        if bytes == 0 || offset > capacity || bytes > capacity - offset {
            return Err(RequestError::InvalidArgument);
        }
        if self.accounts.mapped == self.limit {
            return Err(RequestError::Unsupported);
        }
        let alias = match self.accounts.aliases.entry(handle) {
            alloc::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            alloc::collections::btree_map::Entry::Vacant(entry) => entry.insert(Alias {
                mapping: self.context.map_driver(handle)?,
                refs: 0,
            }),
        };
        let pointer = unsafe { self.context.driver_address(&alias.mapping)?.add(offset) };
        let range = self.accounts
            .ranges
            .entry((pointer as Word, bytes))
            .or_insert((handle, 0));
        if range.0 != handle {
            return Err(RequestError::Protocol);
        }
        range.1 += 1;
        alias.refs += 1;
        self.accounts.mapped += 1;
        Ok(pointer)
    }

    /// Keep a whole BO out of the recycle pool until Alpha has confirmed
    /// that every borrower is gone. Never export a suballocation or padding.
    pub fn pin(&self, address: Word, bytes: Word) -> Result<crate::exec::Mapping, RequestError> {
        let &(handle, _) = self.accounts.ranges.get(&(address, bytes))
            .ok_or(RequestError::InvalidArgument)?;
        if self.context.buffer_bytes(handle)? != bytes {
            return Err(RequestError::InvalidArgument);
        }
        self.context.map(handle)
    }

    pub fn export(&self, address: Word, bytes: Word, memory_types: u32) -> Result<Grant, RequestError> {
        let &(handle, _) = self.accounts.ranges.get(&(address, bytes))
            .ok_or(RequestError::InvalidArgument)?;
        if !memory_types.is_power_of_two() || self.context.buffer_bytes(handle)? != bytes {
            return Err(RequestError::InvalidArgument);
        }
        let alias = self.accounts.aliases.get(&handle).ok_or(RequestError::Protocol)?;
        let pin = self.context.export(&alias.mapping)?;
        Ok(Grant { pin, home: self.home.clone(), bytes, memory_types })
    }

    pub fn export_device(&self, handle: u32, bytes: Word, memory_types: u32) -> Result<Grant, RequestError> {
        if !memory_types.is_power_of_two() {
            return Err(RequestError::InvalidArgument);
        }
        let pin = self.context.export_device(handle, bytes)?;
        Ok(Grant { pin, home: self.home.clone(), bytes, memory_types })
    }

    pub fn authorize(&mut self, id: u32, grant: &Grant) -> Result<(), RequestError> {
        if self.lost() || id == 0 || self.accounts.grants.contains_key(&id)
            || !Rc::ptr_eq(&grant.home, &self.home)
            || self.accounts.grants.len() >= nanami_uapi::gpu::venus::render::MAX_RESOURCES
        {
            return Err(RequestError::InvalidArgument);
        }
        self.accounts.grants.insert(id, grant.clone());
        Ok(())
    }

    pub fn revoke(&mut self, id: u32) {
        // Invalidate future lookups. Previously imported GEM objects have
        // their own pins until the last VkDeviceMemory reference goes away.
        self.accounts.grants.remove(&id);
    }

    fn import(&mut self, id: u32, bytes: Word, memory_type: u32) -> Result<u32, RequestError> {
        let grant = self.accounts.grants.get(&id).ok_or(RequestError::InvalidArgument)?;
        if grant.bytes != bytes || 1u32.checked_shl(memory_type) != Some(grant.memory_types) {
            return Err(RequestError::InvalidArgument);
        }
        let next = self.accounts.next_bo.checked_add(1).ok_or(RequestError::Unsupported)?;
        let handle = self.context.import(next, &grant.pin, bytes)?;
        self.accounts.next_bo = self.accounts.next_bo.max(handle);
        self.imports = self.imports.saturating_add(1);
        Ok(handle)
    }

    pub fn unmap(&mut self, pointer: *mut u8, bytes: Word) -> Result<(), RequestError> {
        let key = (pointer as Word, bytes);
        let &(handle, refs) = self.accounts.ranges.get(&key).ok_or(RequestError::InvalidArgument)?;
        let alias = self.accounts
            .aliases
            .get_mut(&handle)
            .ok_or(RequestError::Protocol)?;
        if alias.refs == 0 || refs == 0 || self.accounts.mapped == 0 {
            return Err(RequestError::Protocol);
        }
        self.accounts.mapped -= 1;
        alias.refs -= 1;
        if alias.refs == 0 {
            self.accounts.aliases.remove(&handle);
        }
        if refs == 1 {
            self.accounts.ranges.remove(&key);
        } else {
            self.accounts.ranges.insert(key, (handle, refs - 1));
        }
        Ok(())
    }

    pub fn create_sync(&mut self, initial: Completion) -> Result<u32, RequestError> {
        if self.accounts.syncs == self.limit {
            return Err(RequestError::Unsupported);
        }
        let handle = self.accounts
            .next_sync
            .checked_add(1)
            .ok_or(RequestError::Unsupported)?;
        self.context.add_sync(handle, initial)?;
        self.accounts.next_sync = handle;
        self.accounts.syncs += 1;
        Ok(handle)
    }

    pub fn destroy_sync(&mut self, handle: u32) -> Result<(), RequestError> {
        self.context.destroy_sync(handle)?;
        self.accounts.syncs -= 1;
        Ok(())
    }

    pub fn set_sync(&mut self, handle: u32, value: Completion) -> Result<(), RequestError> {
        self.context.set_sync(handle, value)
    }

    pub fn query_sync(&self, handle: u32) -> Result<Completion, RequestError> {
        if self.context.lost() {
            return Err(RequestError::Transport);
        }
        self.context
            .completion(handle)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn execute(&mut self, request: &ExecBuffer) -> Result<Outcome, RequestError> {
        if request.objects.len() > self.limit || request.points.len() > self.limit.saturating_mul(2)
        {
            return Err(RequestError::Unsupported);
        }
        self.context.submit(request)
    }
}
