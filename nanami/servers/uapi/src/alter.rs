//! Additive Alter/Linux execution-context API; existing launch requests remain unchanged.
use crate::Word;
// Raw Linux processes keep the native initial SP, but reserve a demand-backed
// 8-MiB stack below it. Native Nanami processes retain their own stack layout.
pub const LINUX_STACK_TOP: Word = 0x0404_0000;
pub const LINUX_STACK_BYTES: Word = 8 * 1024 * 1024;
/// Keep the usual 4 MiB PIE bias unless a LOAD would reach the raw
/// guest's stack (including its guard). The interpreter has its own bias.
pub const fn pie_load_bias(relative_end: Word) -> Word {
    const LOW: Word = 0x0040_0000;
    if relative_end > LINUX_STACK_TOP - LINUX_STACK_BYTES - 0x3000 - LOW {
        0x0800_0000
    } else {
        LOW
    }
}

mod framebuffer_size;
pub use framebuffer_size::FramebufferSize;
pub const ALTER_REQUEST_CONTROL: Word = 0xb101;
pub const ALTER_REQUEST_STATUS: Word = 0xb103;
pub const ALTER_CONTROL_ATTACH_SHARED_MEMORY: Word = 1;

pub const ALTER_REQUEST_PREPARE_CONTEXT: Word = 0xb108;
pub const ALTER_REQUEST_START_CONTEXT: Word = 0xb109;
pub const ALTER_REQUEST_DELETE_CONTEXT: Word = 0xb10a;
pub const ALTER_REQUEST_SIGNAL_CONTEXT: Word = 0xb10b;
pub const ALTER_CONTEXT_READONLY: Word = 1;
/// Explicit opt-in to a window-local framebuffer and input session.
pub const ALTER_CONTEXT_GRAPHICS: Word = 1 << 1;
/// An additional packed FramebufferSize follows argc/envc in the launch block.
pub const ALTER_CONTEXT_FB_SIZE: Word = 1 << 2;
/// Access the supervised render device while keeping the caller's terminal.
pub const ALTER_CONTEXT_RENDER_ONLY: Word = 1 << 5;
/// Per-launch Linux execution policy. Zero is the legacy, isolated path.
/// Both wire formats reserve bit 4. There is no guest argv or env override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionMode {
    #[default]
    Isolated,
    UnderTheDesk,
}

impl ExecutionMode {
    const UTD: Word = 1 << 4;

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        match bytes {
            b"isolated" => Some(Self::Isolated),
            b"utd" => Some(Self::UnderTheDesk),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::UnderTheDesk => "utd",
        }
    }

    pub const fn flags(self) -> Word {
        match self {
            Self::Isolated => 0,
            Self::UnderTheDesk => Self::UTD,
        }
    }

    pub const fn from_flags(flags: Word) -> Self {
        if flags & Self::UTD != 0 {
            Self::UnderTheDesk
        } else {
            Self::Isolated
        }
    }
}

const ALTER_CONTEXT_FLAGS: Word = ALTER_CONTEXT_READONLY
    | ALTER_CONTEXT_GRAPHICS
    | ALTER_CONTEXT_FB_SIZE
    | ALTER_CONTEXT_RENDER_ONLY
    | ExecutionMode::UTD;
pub const ALTER_CONTEXT_ABI: Word = 1;
pub const ALTER_CONTEXT_HEADER_BYTES: usize = 48;

pub struct ExecutionRequest<'a> {
    pub root: &'a [u8],
    pub cwd: &'a [u8],
    pub executable: &'a [u8],
    /// Alter argc/envc, optional packed size with ALTER_CONTEXT_FB_SIZE, then
    /// NUL-terminated argv/envp. Without the flag the legacy layout is unchanged.
    pub launch: &'a [u8],
    pub flags: Word,
}

impl<'a> ExecutionRequest<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < ALTER_CONTEXT_HEADER_BYTES {
            return None;
        }
        let word = |index: usize| -> Option<usize> {
            Some(u64::from_le_bytes(bytes.get(index * 8..index * 8 + 8)?.try_into().ok()?) as usize)
        };
        if word(0)? != ALTER_CONTEXT_ABI || !valid_flags(word(1)?) {
            return None;
        }
        let mut cursor = ALTER_CONTEXT_HEADER_BYTES;
        let mut take = |len: usize| {
            let end = cursor.checked_add(len)?;
            let result = bytes.get(cursor..end)?;
            cursor = end;
            Some(result)
        };
        let root = take(word(2)?)?;
        let cwd = take(word(3)?)?;
        let executable = take(word(4)?)?;
        let launch = take(word(5)?)?;
        if cursor != bytes.len() {
            return None;
        }
        Some(Self {
            root,
            cwd,
            executable,
            launch,
            flags: word(1)?,
        })
    }

    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        let parts = [self.root, self.cwd, self.executable, self.launch];
        let size = parts
            .iter()
            .try_fold(ALTER_CONTEXT_HEADER_BYTES, |total, part| {
                total.checked_add(part.len())
            })?;
        if size > out.len() || !valid_flags(self.flags) {
            return None;
        }
        for (index, value) in [
            ALTER_CONTEXT_ABI,
            self.flags,
            self.root.len(),
            self.cwd.len(),
            self.executable.len(),
            self.launch.len(),
        ]
        .iter()
        .enumerate()
        {
            out[index * 8..index * 8 + 8].copy_from_slice(&(*value as u64).to_le_bytes());
        }
        let mut cursor = ALTER_CONTEXT_HEADER_BYTES;
        for part in parts {
            out[cursor..cursor + part.len()].copy_from_slice(part);
            cursor += part.len();
        }
        Some(size)
    }
}

fn valid_flags(flags: Word) -> bool {
    flags & !ALTER_CONTEXT_FLAGS == 0
        && (flags & ALTER_CONTEXT_FB_SIZE == 0 || flags & ALTER_CONTEXT_GRAPHICS != 0)
        && (flags & ALTER_CONTEXT_RENDER_ONLY == 0
            || flags & (ALTER_CONTEXT_GRAPHICS | ALTER_CONTEXT_FB_SIZE) == ALTER_CONTEXT_GRAPHICS)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_wire_is_bounded_and_rejects_trailing_data() {
        let request = ExecutionRequest {
            root: b"/bundle/rootfs",
            cwd: b"/",
            executable: b"/bin/busybox",
            launch: b"payload",
            flags: ALTER_CONTEXT_READONLY,
        };
        let mut bytes = [0; 128];
        let size = request.encode(&mut bytes).unwrap();
        let decoded = ExecutionRequest::decode(&bytes[..size]).unwrap();
        assert_eq!(decoded.root, request.root);
        assert_eq!(decoded.launch, request.launch);
        for end in 0..size {
            assert!(ExecutionRequest::decode(&bytes[..end]).is_none());
        }
        assert!(ExecutionRequest::decode(&bytes[..size + 1]).is_none());
        bytes[8] = (ALTER_CONTEXT_READONLY | ALTER_CONTEXT_GRAPHICS) as u8;
        assert!(ExecutionRequest::decode(&bytes[..size]).is_some());
        bytes[8] = 4;
        assert!(ExecutionRequest::decode(&bytes[..size]).is_none());
    }

    #[test]
    fn optional_context_size_preserves_arguments_and_requires_graphics() {
        let size = FramebufferSize::new(1280, 720).unwrap();
        let mut launch = [0; 32];
        launch[..8].copy_from_slice(&1u64.to_le_bytes());
        launch[16..24].copy_from_slice(&(size.packed() as u64).to_le_bytes());
        launch[24..].copy_from_slice(b"/init\0\0\0");
        let mut request = ExecutionRequest {
            root: b"/bundle/rootfs",
            cwd: b"/",
            executable: b"/init",
            launch: &launch[..30],
            flags: ALTER_CONTEXT_GRAPHICS | ALTER_CONTEXT_FB_SIZE,
        };
        let mut bytes = [0; 128];
        let len = request.encode(&mut bytes).unwrap();
        let decoded = ExecutionRequest::decode(&bytes[..len]).unwrap();
        assert_eq!(decoded.flags, request.flags);
        assert_eq!(decoded.launch, request.launch);
        assert_eq!(
            ExecutionMode::from_flags(decoded.flags),
            ExecutionMode::Isolated
        );
        let packed = u64::from_le_bytes(decoded.launch[16..24].try_into().unwrap()) as usize;
        assert_eq!(FramebufferSize::from_packed(packed), Some(size));
        assert_eq!(&decoded.launch[24..], b"/init\0");
        request.flags |= ExecutionMode::UnderTheDesk.flags();
        let size = request.encode(&mut bytes).unwrap();
        let decoded = ExecutionRequest::decode(&bytes[..size]).unwrap();
        assert_eq!(
            ExecutionMode::from_flags(decoded.flags),
            ExecutionMode::UnderTheDesk
        );
        assert_eq!(decoded.launch, request.launch);
        request.flags = ALTER_CONTEXT_FB_SIZE;
        assert!(request.encode(&mut bytes).is_none());
        bytes[8] = ALTER_CONTEXT_FB_SIZE as u8;
        assert!(ExecutionRequest::decode(&bytes[..len]).is_none());
        bytes[8] = (ALTER_CONTEXT_GRAPHICS | (1 << 3)) as u8;
        assert!(ExecutionRequest::decode(&bytes[..len]).is_none());
        for flags in [ALTER_CONTEXT_RENDER_ONLY,
            ALTER_CONTEXT_GRAPHICS | ALTER_CONTEXT_RENDER_ONLY | ALTER_CONTEXT_FB_SIZE] {
            request.flags = flags;
            assert!(request.encode(&mut bytes).is_none());
            bytes[8] = flags as u8;
            assert!(ExecutionRequest::decode(&bytes[..len]).is_none());
        }
        request.flags = ALTER_CONTEXT_GRAPHICS | ALTER_CONTEXT_RENDER_ONLY;
        let len = request.encode(&mut bytes).unwrap();
        assert_eq!(ExecutionRequest::decode(&bytes[..len]).unwrap().flags, request.flags);
    }
}

/// Private Venus context owned by the native launcher of one graphics
/// process. The control mailbox is distinct from the mapped Venus ring.
pub mod venus {
    use super::Word;

    pub const REQUEST: Word = 0xb10c;
    pub const VERSION: Word = 1;
    pub const ATTACH: Word = (VERSION << 32) | 1;
    pub const SUBMIT: Word = (VERSION << 32) | 2;
    pub const CLOSE: Word = (VERSION << 32) | 3;
    /// Exchange a VkDeviceMemory ID for a page vector after the fence.
    pub const EXPORT: Word = (VERSION << 32) | 4;
    pub const MAX_EXPORT_PAGES: Word = 256;
    pub const NOTIFICATION_SLOT: Word = 31;
    pub const EVENT: Word = 1;
    pub const CONTROL_OFFSET: Word = 8;
    pub const MAX_CONTROL: Word = 1024;
    /// ATTACH with this byte count asks for the Venus capset extension
    /// mask at CONTROL_OFFSET. A zero request keeps the legacy handshake.
    pub const EXTENSION_WORDS: Word = 32;
    pub const EXTENSION_BYTES: Word = EXTENSION_WORDS * 4;
    pub const PAGE: Word = 4096;
    pub const RING_BYTES: Word = 2048;

    /// A synchronous indirect stream can borrow the tail of the reply
    /// page until its ring record retires. Keep input and reply disjoint.
    pub fn indirect_offset(reply: Word, commands: Word) -> Option<Word> {
        if commands == 0 || (commands | reply) & 3 != 0 || reply > PAGE {
            return None;
        }
        let offset = reply.next_multiple_of(8);
        (commands <= PAGE - offset).then_some(offset)
    }

    pub const RESOURCE: u32 = 1;
    pub const CONTEXT: u32 = 1;
}

pub mod webgpu;
