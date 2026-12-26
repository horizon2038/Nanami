//! Host software execution of the real provider protocol, not a hardware model.
use crate::{RequestError, Word};
use nanami_uapi::gpu::*;
use std::{
    alloc::{alloc_zeroed, dealloc, Layout as MemoryLayout},
    cell::RefCell,
    collections::BTreeMap,
};
#[path = "../../../nanami/servers/libs/nanami-gpu/src/lib.rs"]
pub mod provider;
use provider::{Backend, Buffer};
struct Memory {
    pointer: Word,
    bytes: Word,
    refs: usize,
}
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe {
            dealloc(
                self.pointer as *mut u8,
                MemoryLayout::from_size_align(self.bytes, 4096).unwrap(),
            );
        }
    }
}
#[derive(Default)]
pub struct Fake {
    pub display_layout: Option<Layout>,
    pub display_owner: Word,
    pub direct: bool,
    pub pipe: Option<u32>,
    pub frames_per_park: u32,
    pub scanout: Option<Word>,
    pub scanout_address: Word,
    pub scanout_writes: Vec<Rect>,
    pub direct_only: bool,
    pub no_scanout_memory: bool,
    pub accelerated: Word,
    pub fills: usize,
    pub copies: usize,
    pub presents: usize,
    pub batch_supported: bool,
    pub batches: Vec<Vec<Rect>>,
    pub fail_work: bool,
    pub fail_release: bool,
    pub dead_owners: std::collections::BTreeSet<Word>,
    pub presented: Vec<u8>,
    pub calls: Vec<(Word, [Word; 4], u8)>,
    pub delay_notification: Option<(Word, Word)>,
    pub shared_sleeps: usize,
    pub private_sleeps: usize,
    pub fail_notification: bool,
}
thread_local! {
    static MEMORY: RefCell<BTreeMap<Word, Memory>> = RefCell::new(BTreeMap::new());
    static SERVICE: RefCell<provider::Service> = RefCell::new(provider::Service::default());
    pub static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
    static CALLER: std::cell::Cell<Word> = const { std::cell::Cell::new(42) };
}
pub fn reset() {
    SERVICE.with(|service| *service.borrow_mut() = provider::Service::default());
    MEMORY.with(|memory| memory.borrow_mut().clear());
    FAKE.with(|fake| *fake.borrow_mut() = Fake::default());
    CALLER.with(|caller| caller.set(42));
}
pub fn caller(pid: Word) {
    CALLER.with(|caller| caller.set(pid));
}
pub fn shared(_: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    let layout = MemoryLayout::from_size_align(bytes, 4096).unwrap();
    let pointer = unsafe { alloc_zeroed(layout) } as Word;
    assert_ne!(pointer, 0);
    MEMORY.with(|memory| {
        memory.borrow_mut().insert(
            pointer,
            Memory {
                pointer,
                bytes,
                refs: 2,
            },
        );
    });
    Ok((pointer, pointer))
}
pub fn release_if_owned(address: Word, bytes: Word) -> bool {
    MEMORY.with(|memory| {
        let mut memory = memory.borrow_mut();
        let Some(block) = memory.get_mut(&address) else {
            return false;
        };
        assert_eq!(block.bytes, bytes);
        block.refs -= 1;
        if block.refs == 0 {
            memory.remove(&address);
        }
        true
    })
}
impl Backend for Fake {
    fn display(&self) -> Result<provider::Display, RequestError> {
        use nanami_uapi::gfx::display::transaction::*;
        Ok(provider::Display {
            info: DisplayInfo {
                kind: FRAMEBUFFER,
                max_damage: if self.batch_supported {
                    MAX_DAMAGE as u8
                } else {
                    1
                },
                features: DAMAGE_TRACKING
                    | if self.direct { DIRECT_SCANOUT } else { 0 }
                    | if self.pipe.is_some() { VBLANK } else { 0 },
            },
            layout: self
                .display_layout
                .unwrap_or_else(|| Layout::new(80, 40, 384).unwrap()),
            owner: self.display_owner,
        })
    }
    fn vblank_counter(&self) -> Result<u32, RequestError> {
        self.pipe.ok_or(RequestError::Unsupported)
    }
    fn allocate_scanout(&mut self, owner: Word, layout: Layout) -> Result<provider::Allocation, RequestError> {
        if self.no_scanout_memory {
            return Err(RequestError::Unsupported);
        }
        let mut allocation = self.allocate(owner, layout)?;
        allocation.gpu = allocation.local;
        Ok(allocation)
    }
    fn test_scanout(&self, source: Buffer) -> Result<(), RequestError> {
        assert!(self.direct);
        if self.direct_only && source.allocation.gpu == 0 {
            return Err(RequestError::Unsupported);
        }
        Ok(())
    }
    fn scanout(&mut self, source: Buffer, writes: &[Rect]) -> Result<(), RequestError> {
        if self.fail_work {
            return Err(RequestError::Transport);
        }
        self.scanout_writes = writes.to_vec();
        self.scanout = Some(source.id);
        self.scanout_address = source.allocation.local;
        Ok(())
    }
    fn detach_scanout(&mut self, source: Buffer) -> Result<(), RequestError> {
        assert_eq!(self.scanout, Some(source.id));
        if self.fail_work {
            return Err(RequestError::Transport);
        }
        self.scanout = None;
        self.scanout_address = 0;
        Ok(())
    }
    fn owner_alive(&mut self, owner: Word) -> Result<bool, RequestError> {
        Ok(!self.dead_owners.contains(&owner))
    }
    fn accelerated(&self) -> Word {
        self.accelerated
    }
    fn allocate(
        &mut self,
        owner: Word,
        layout: Layout,
    ) -> Result<provider::Allocation, RequestError> {
        let (local, peer) = shared(owner, layout.bytes)?;
        Ok(provider::Allocation {
            local,
            peer,
            gpu: 0,
        })
    }
    fn release(&mut self, buffer: Buffer) -> Result<(), RequestError> {
        if self.fail_release {
            return Err(RequestError::Transport);
        }
        assert!(release_if_owned(
            buffer.allocation.local,
            buffer.layout.bytes
        ));
        Ok(())
    }
    fn fill(&mut self, buffer: Buffer, rect: Rect, color: u32) -> Result<(), RequestError> {
        self.fills += 1;
        if self.fail_work {
            return Err(RequestError::Transport);
        }
        provider::cpu_fill(buffer, rect, color);
        Ok(())
    }
    fn copy(
        &mut self,
        source: Buffer,
        target: Buffer,
        rect: Rect,
        x: Word,
        y: Word,
    ) -> Result<(), RequestError> {
        self.copies += 1;
        if self.fail_work {
            return Err(RequestError::Transport);
        }
        provider::cpu_copy(source, target, rect, x, y);
        Ok(())
    }
    fn present(&mut self, source: Buffer, _: Rect) -> Result<(), RequestError> {
        self.record_present(source)
    }
    fn present_batch(&mut self, source: Buffer, rects: &[Rect]) -> Result<(), RequestError> {
        if !self.batch_supported {
            return Err(RequestError::Unsupported);
        }
        self.batches.push(rects.to_vec());
        self.record_present(source)
    }
}
impl Fake {
    fn record_present(&mut self, source: Buffer) -> Result<(), RequestError> {
        self.presents += 1;
        if self.fail_work {
            return Err(RequestError::Transport);
        }
        self.presented = unsafe {
            std::slice::from_raw_parts(source.allocation.local as *const u8, source.layout.bytes)
        }
        .to_vec();
        Ok(())
    }
}
pub fn call(code: Word, args: [Word; 4], words: u8) -> Result<(Word, Word, Word), RequestError> {
    use nanami_uapi::gfx::display::transaction::*;
    let expected = match code {
        GET_DISPLAY_INFO | WAIT_VBLANK | ENUMERATE_MODES | GET_SUPPORTED_FORMATS | RELEASE_IMAGE | TEST_SCANOUT => 2,
        SCANOUT => if args[1..] == [0; 3] { 2 } else { 5 },
        IMPORT_IMAGE | TEST_COMMIT | COMMIT => 5,
        resource::GET_PROTOCOL_INFO | resource::OPEN_SESSION | resource::CLOSE_SESSION => 2,
        resource::QUERY_RESOURCE if args[2] == 0 => 3,
        resource::RELEASE_RESOURCE | resource::UNMAP_RESOURCE | resource::QUERY_SYNC => 3,
        resource::CREATE_IMAGE | resource::CREATE_PACKED_IMAGE | resource::CREATE_MAPPED_IMAGE | resource::IMPORT_FROM
        | resource::EXPORT_RESOURCE | resource::WAIT_SYNC | resource::ACCEPT_CHANNEL => 5,
        resource::CREATE_RESOURCE | resource::CREATE_SYNC | resource::MAP_RESOURCE
        | resource::IMPORT_RESOURCE | resource::QUERY_RESOURCE | resource::SIGNAL_SYNC | resource::CANCEL_WAIT | resource::CREATE_CHANNEL => 4,
        GET_INFO => 1,
        CREATE | CREATE_SCANOUT | PRESENT => 4,
        DESTROY => 2,
        FILL | COPY | PRESENT_BATCH => 5,
        _ => panic!("Unknown GPU operation"),
    };
    assert_eq!(words, expected);
    FAKE.with(|fake| fake.borrow_mut().calls.push((code, args, words)));
    let result = SERVICE.with(|service| {
        FAKE.with(|fake| {
            service.borrow_mut().request(
                CALLER.with(|caller| caller.get()),
                code,
                args,
                &mut *fake.borrow_mut(),
            )
        })
    });
    match result {
        Ok((a, b)) => Ok((0, a, b)),
        Err(RequestError::Status(status)) => Ok((status, 0, 0)),
        Err(RequestError::InvalidArgument) => Ok((1, 0, 0)),
        Err(RequestError::Unsupported) => Ok((4, 0, 0)),
        Err(_) => Ok((5, 0, 0)),
    }
}

pub fn create(bytes: Word) -> Result<Word, RequestError> {
    let (addr, _) = shared(0, bytes)?;
    assert!(release_if_owned(addr, bytes));
    Ok(addr)
}

pub fn share(_: Word, local: Word, bytes: Word) -> Result<Word, RequestError> {
    MEMORY.with_borrow_mut(|memory| {
        let block = memory.get_mut(&local).unwrap();
        assert_eq!(block.bytes, bytes);
        block.refs += 1;
        Ok(local)
    })
}

pub fn live() -> usize {
    MEMORY.with_borrow(|memory| memory.len())
}
