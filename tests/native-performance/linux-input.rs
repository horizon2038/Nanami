//! Production absolute normalization and event ingestion, including queue overflow.
#![allow(dead_code)]
extern crate self as a9n_abi;
extern crate self as nanami_runtime;
pub use std::println;
type Word = usize;
#[path = "../../nanami/servers/apps/alter/shared/src/common/console.rs"]
mod codec;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/input_device.rs"]
mod input_device;
mod state {
    pub const ALTER_EVDEV_QUEUE_CAPACITY: usize = 128;
    pub const ALTER_EVDEV_KEY_BYTES: usize = 96;
}
mod input {
    pub use nanami_uapi::input::*;
    pub fn unpack_input_event(_: usize) -> (usize, usize, i16, i16, usize) {
        unreachable!()
    }
}
mod honoka {
    pub const HONOKA_INPUT_FLAG_ABSOLUTE: usize = 1;
    pub struct WindowEventQueue;
    impl WindowEventQueue {
        pub fn new(_: usize) -> Self {
            Self
        }
        pub fn pop(&mut self) -> Option<usize> {
            None
        }
    }
    pub fn honoka_resize_viewport(_: usize, _: usize, _: usize, _: usize) -> Result<(), i32> {
        unreachable!()
    }
}
mod common {
    pub mod signals {
        pub const SIGTERM: usize = 15;
        pub struct Info;
        impl Info {
            pub fn new(_: usize, _: usize, _: usize) -> Self {
                Self
            }
        }
    }
}
mod signals_runtime {
    pub fn queue_group(
        _: &mut super::Runtime,
        _: usize,
        _: super::common::signals::Info,
    ) -> Result<(), i32> {
        unreachable!()
    }
}
mod console {
    pub fn device(_: super::LinuxFile) -> Option<()> {
        None
    }
    pub fn read(
        _: &mut super::Runtime,
        _: usize,
        _: super::LinuxFile,
        _: usize,
        _: usize,
    ) -> Result<usize, i32> {
        unreachable!()
    }
}
mod process {
    pub fn write_personality_syscall_return(
        _: usize,
        _: super::LinuxSyscallContext,
        _: isize,
        _: usize,
    ) -> Result<(), i32> {
        unreachable!()
    }
}
mod arch {
    pub mod process_control_block {
        pub fn resume(_: usize) -> Result<(), i32> {
            unreachable!()
        }
    }
}
const EAGAIN: i32 = 11;
const EBADF: i32 = 9;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENODEV: i32 = 19;
const ENOTTY: i32 = 25;
const ENOENT: i32 = 2;
const LINUX_EVIOCGID: usize = 0x8008_4502;
const LINUX_EVIOCGVERSION: usize = 0x8004_4501;
const LINUX_EV_KEY: u16 = 1;
const LINUX_EV_REL: u16 = 2;
const LINUX_EV_ABS: u16 = 3;
const LINUX_ABS_X: u16 = 0;
const LINUX_ABS_Y: u16 = 1;
const LINUX_EV_SYN: u16 = 0;
const LINUX_INPUT_EVENT_BYTES: usize = 24;
const LINUX_REL_WHEEL: u16 = 8;
const LINUX_REL_X: u16 = 0;
const LINUX_REL_Y: u16 = 1;
const LINUX_SYN_REPORT: u16 = 0;
fn write_target_memory(runtime: &Runtime, _: Word, address: Word, bytes: Word) -> Result<(), i32> {
    if address == 0 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(runtime.posix_scratch as *const u8, address as *mut u8, bytes);
    }
    Ok(())
}
unsafe fn write_u16(_: Word, _: u16) {
    unreachable!()
}
unsafe fn write_u32(_: Word, _: u32) {
    unreachable!()
}
unsafe fn write_u64(_: Word, _: u64) {
    unreachable!()
}
#[derive(Clone, Copy, PartialEq)]
enum LinuxFileKind {
    Empty,
    EvdevMouse,
    EvdevKeyboard,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    kind: LinuxFileKind,
    resource: Word,
}
#[derive(Clone, Copy)]
struct LinuxSyscallContext;
impl LinuxSyscallContext {
    const EMPTY: Self = Self;
}
#[derive(Clone, Copy)]
struct Process {
    pid: Word,
    pcb: Word,
    personality: Word,
    device_read_waiting: bool,
    device_read_fd: Word,
    device_read_buffer: Word,
    device_read_len: Word,
    device_read_context: LinuxSyscallContext,
}
impl Process {
    fn signal_stopped(&self) -> bool {
        false
    }
}
struct Graphics {
    active: bool,
    root_pid: Word,
    input_queue: Word,
    honoka_port: Word,
    window_id: Word,
    width: Word,
    height: Word,
    mouse_x: i32,
    mouse_y: i32,
    mouse_position_valid: bool,
    console: codec::Console,
    input_keys: [u8; 96],
    keyboard_events: [Word; 128],
    keyboard_head: usize,
    keyboard_tail: usize,
    mouse_events: [Word; 128],
    mouse_head: usize,
    mouse_tail: usize,
}
impl Graphics {
    fn new() -> Self {
        Self {
            active: true,
            root_pid: 1,
            input_queue: 0,
            honoka_port: 0,
            window_id: 1,
            width: 800,
            height: 600,
            mouse_x: 0,
            mouse_y: 0,
            mouse_position_valid: false,
            console: codec::Console::EMPTY,
            input_keys: [0; 96],
            keyboard_events: [0; 128],
            keyboard_head: 0,
            keyboard_tail: 0,
            mouse_events: [0; 128],
            mouse_head: 0,
            mouse_tail: 0,
        }
    }
}
struct Runtime {
    input_keys: [u8; 96],
    input_queue: Word,
    graphics: [Graphics; 2],
    managed: [Process; 0],
    posix_scratch: Word,
    posix_scratch_size: Word,
}
impl Runtime {
    fn resume_guest(&mut self, _: usize, pcb: usize) -> Result<(), ()> {
        a9n_abi::arch::process_control_block::resume(pcb).map_err(|_| ())
    }
    fn new() -> Self {
        Self {
            input_keys: [0; 96],
            input_queue: 0,
            graphics: [Graphics::new(), Graphics::new()],
            managed: [],
            posix_scratch: 0,
            posix_scratch_size: 0,
        }
    }
    fn push_keyboard_event(&mut self, _: Word) {
        unreachable!()
    }
    fn push_mouse_event(&mut self, _: Word) {
        unreachable!()
    }
    fn pop_keyboard_event(&mut self) -> Option<Word> {
        unreachable!()
    }
    fn pop_mouse_event(&mut self) -> Option<Word> {
        unreachable!()
    }
    fn keyboard_event_ready(&self) -> bool {
        unreachable!()
    }
    fn mouse_event_ready(&self) -> bool {
        unreachable!()
    }
    fn linux_file(&self, _: Word, _: Word) -> Option<LinuxFile> {
        None
    }
}
fn absolute(runtime: &mut Runtime, id: Word, x: i32, y: i32) {
    input_device::move_mouse(runtime, id, x, y, honoka::HONOKA_INPUT_FLAG_ABSOLUTE);
}

fn report(runtime: &mut Runtime) -> Vec<(u16, u16, i32)> {
    let mut records = Vec::new();
    while let Some(word) = input_device::pop_mouse_event(runtime, 1) {
        let event = input_device::unpack_linux_input_event(word);
        if event.0 == 0 {
            return records;
        }
        records.push(event);
    }
    panic!("missing SYN_REPORT");
}

#[test]
fn stalled_xorg_gets_the_latest_position_in_one_report_even_across_wrap() {
    let mut r = Runtime::new();
    r.graphics[0].mouse_head = 127;
    r.graphics[0].mouse_tail = 127;
    for x in 0..4096 {
        absolute(&mut r, 1, x % 800, x % 600);
    }
    absolute(&mut r, 1, 999, -1);
    assert_eq!(report(&mut r), [(3, 0, 799), (3, 1, 0)]);
    assert!(!input_device::mouse_event_ready(&r, 1));
    assert!(!input_device::mouse_event_ready(&r, 2));
    input_device::move_mouse(&mut r, 1, -9, 12, 0);
    assert_eq!(report(&mut r), [(3, 0, 790), (3, 1, 12)]);
}

#[test]
fn motion_never_overwrites_a_partial_packet_or_crosses_a_button_or_wheel() {
    let mut r = Runtime::new();
    absolute(&mut r, 1, 5, 6);
    let x = input_device::pop_mouse_event(&mut r, 1).unwrap();
    assert_eq!(input_device::unpack_linux_input_event(x), (3, 0, 5));
    for (kind, code, value, x) in [(1, 0x110, 1, 10), (2, 8, -1, 20), (1, 0x110, 0, 30)] {
        for i in 0..1024 {
            absolute(&mut r, 1, i % 400, 80);
        }
        absolute(&mut r, 1, x, 20);
        let event = input_device::pack_linux_input_event(kind, code, value);
        input_device::push_mouse_event(&mut r, 1, event);
        input_device::push_mouse_event(&mut r, 1, 0);
    }
    assert_eq!(report(&mut r), [(3, 1, 6)]);
    for (kind, code, value, x) in [(1, 0x110, 1, 10), (2, 8, -1, 20), (1, 0x110, 0, 30)] {
        assert_eq!(report(&mut r), [(3, 0, x), (3, 1, 20)]);
        assert_eq!(report(&mut r), [(kind, code, value)]);
    }
    assert!(!input_device::mouse_event_ready(&r, 1));
}

#[test]
fn evdev_reports_per_window_absinfo_and_keeps_the_raw_mouse_relative() {
    use input_device::sys_evdev_ioctl as ioctl;
    let mut r = Runtime::new();
    let mut scratch = [0u8; 96];
    r.posix_scratch = scratch.as_mut_ptr() as usize;
    r.posix_scratch_size = scratch.len();
    let mouse = LinuxFile { kind: LinuxFileKind::EvdevMouse, resource: (1 << 32) | 8 };
    let raw = LinuxFile { resource: 8, ..mouse };
    let mut info = [0i32; 6];
    let addr = info.as_mut_ptr() as Word;
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80084520, addr), Ok(8));
    assert_eq!(info[0], 0xf);
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80084522, addr), Ok(8));
    assert_eq!(info[0], 1 << 8);
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80084523, addr), Ok(8));
    assert_eq!(info[0], 3);
    assert_eq!(ioctl(&mut r, 1, raw, 0x80084520, addr), Ok(8));
    assert_eq!(info[0], 7);
    assert_eq!(ioctl(&mut r, 1, raw, 0x80084522, addr), Ok(8));
    assert_eq!(info[0], (1 << 8) | 3);
    assert_eq!(ioctl(&mut r, 1, raw, 0x80184540, addr), Err(ENOTTY));
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80184540, addr), Ok(0));
    assert_eq!(info, [400, 0, 799, 0, 0, 0]);
    absolute(&mut r, 2, 34, 9);
    absolute(&mut r, 1, 222, 111);
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80184541, addr), Ok(0));
    assert_eq!(info, [111, 0, 599, 0, 0, 0]);
    info[5] = 77;
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80144540, addr), Ok(0));
    assert_eq!(info, [222, 0, 799, 0, 0, 77]);
    r.graphics[0].active = false;
    assert_eq!(ioctl(&mut r, 1, mouse, 0x80184540, addr), Err(ENODEV));
}

#[test]
fn libevdev_queries_preserve_window_local_pressed_keys_after_queue_reads() {
    let mut runtime = Runtime::new();
    let mut scratch = [0u8; 256];
    runtime.posix_scratch = scratch.as_mut_ptr() as usize;
    runtime.posix_scratch_size = scratch.len();
    let keyboard = LinuxFile {
        kind: LinuxFileKind::EvdevKeyboard,
        resource: (1 << 32) | 7,
    };
    let mouse = LinuxFile {
        kind: LinuxFileKind::EvdevMouse,
        resource: (1 << 32) | 8,
    };
    let mut bitmap = [0u8; 96];
    let address = bitmap.as_mut_ptr() as usize;
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, keyboard, 0x80ff4507, address),
        Err(ENOENT)
    );
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, keyboard, 0x80ff4508, address),
        Err(ENOENT)
    );
    input_device::push_keyboard_event(
        &mut runtime,
        1,
        input_device::pack_linux_input_event(1, 30, 1),
    );
    input_device::push_mouse_event(
        &mut runtime,
        1,
        input_device::pack_linux_input_event(1, 0x110, 1),
    );
    input_device::pop_keyboard_event(&mut runtime, 1).unwrap();
    input_device::pop_mouse_event(&mut runtime, 1).unwrap();
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, keyboard, 0x80604518, address),
        Ok(96)
    );
    assert_eq!(bitmap[30 / 8], 1 << (30 & 7));
    assert_eq!(bitmap[0x110 / 8], 0);
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, mouse, 0x80604518, address),
        Ok(96)
    );
    assert_eq!(bitmap[30 / 8], 0);
    assert_eq!(bitmap[0x110 / 8], 1);
    let other = LinuxFile {
        resource: (2 << 32) | 7,
        ..keyboard
    };
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, other, 0x80604518, address),
        Ok(96)
    );
    assert!(bitmap.iter().all(|byte| *byte == 0));
    input_device::push_keyboard_event(
        &mut runtime,
        1,
        input_device::pack_linux_input_event(1, 30, 0),
    );
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, keyboard, 0x80604518, address),
        Ok(96)
    );
    assert!(bitmap.iter().all(|byte| *byte == 0));
    for number in [0x09, 0x19, 0x1b] {
        assert_eq!(
            input_device::sys_evdev_ioctl(&mut runtime, 1, keyboard, 0x80084500 | number, address),
            Ok(8)
        );
        assert_eq!(&bitmap[..8], &[0; 8]);
    }
    assert_eq!(
        input_device::sys_evdev_ioctl(&mut runtime, 1, mouse, 0x80084509, address),
        Ok(8)
    );
    assert_eq!(bitmap[0], 1);
}
#[test]
fn evdev_overflow_cannot_drop_legacy_mouse_displacement() {
    let mut runtime = Runtime::new();
    let mouse = &mut runtime.graphics[0].console.mouse;
    mouse.announce();
    while mouse.pop().is_some() {}
    runtime.graphics[0].console.display_mode = 1;
    // Deliberately exceed both the byte queue and the evdev ring before a read.
    for pass in 0..4 {
        for x in 0..800 {
            let x = if pass % 2 == 0 { x } else { 799 - x };
            absolute(&mut runtime, 1, x, 123);
        }
    }
    absolute(&mut runtime, 1, 731, 417);
    let mut bytes = Vec::new();
    while let Some(byte) = runtime.graphics[0].console.mouse.pop() {
        bytes.push(byte);
    }
    assert_eq!(bytes.len() % 3, 0);
    let dx: i32 = bytes.chunks(3).map(|p| p[1] as i8 as i32).sum();
    let dy: i32 = bytes.chunks(3).map(|p| -(p[2] as i8 as i32)).sum();
    assert_eq!((400 + dx, 300 + dy), (731, 417));
    let mut pointer = (400, 300);
    for packet in bytes.chunks(3) {
        pointer.0 = (pointer.0 + packet[1] as i8 as i32).clamp(0, 799);
        pointer.1 = (pointer.1 - packet[2] as i8 as i32).clamp(0, 599);
    }
    assert_eq!(pointer, (731, 417));
    // The independent evdev reader still has records, not duplicated PS/2 bytes.
    assert!(input_device::mouse_event_ready(&runtime, 1));
    assert!(!runtime.graphics[0].console.mouse.ready());
    assert!(!runtime.graphics[1].console.mouse.ready());
}
#[test]
fn oversized_viewport_edges_and_reentry_do_not_advance_the_baseline_outside_x() {
    let mut runtime = Runtime::new();
    runtime.graphics[0].console.display_mode = 1;
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 1, 1200, 900, 1),
        (399, 299)
    );
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 1, 700, 500, 1),
        (-99, -99)
    );
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 1, -100, -100, 1),
        (-700, -500)
    );
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 1, 400, 300, 1),
        (400, 300)
    );
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 2, 400, 300, 1),
        (0, 0)
    );
    assert_eq!(
        input_device::normalize_mouse_movement(&mut runtime, 1, -3, 2, 0),
        (-3, 2)
    );
}
