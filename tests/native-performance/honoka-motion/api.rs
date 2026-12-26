use super::*;

pub fn call_port(
    _: Word,
    code: Word,
    a: Word,
    b: Word,
    c: Word,
    d: Word,
    words: u8,
) -> Result<(Word, Word, Word), RequestError> {
    if gpu_mock::provider::Service::handles(code) {
        let result = gpu_mock::call(code, [a, b, c, d], words)?;
        if code == gpu::PRESENT && result.0 == 0 {
            PRESENTED.with(|rects| {
                rects.borrow_mut().push(framebuffer::Rect::new(
                    (b & 0xffff_ffff) as i32,
                    (b >> 32) as i32,
                    (c & 0xffff_ffff) as i32,
                    (c >> 32) as i32,
                ))
            });
        }
        return Ok(result);
    }
    IMAGE_SERVER.with_borrow_mut(|server| {
        let (owner,desktop,compositor) = server.as_mut().expect("unexpected IPC");
        gpu_mock::caller(*desktop);
        let reply = if code == honoka_api::HONOKA_REQUEST_GET_WINDOW_CONTENT_SIZE {
            compositor.window_content_size(*owner,a).map(|(w,h)| (w|(h<<32),0))
        } else {
            compositor.image_request(*owner,code,[a,b,c,d])
        };
        gpu_mock::caller(*owner);
        let (x,y) = reply?;
        if LOSE_REPLY.with(|flag| flag.replace(false)) {
            return Err(RequestError::Transport);
        }
        Ok((OS_RESPONSE_OK,x,y))
    })
}
thread_local! {
    pub static IMAGE_SERVER: RefCell<Option<(Word,Word,compositor::Compositor)>> = const {RefCell::new(None)};
    pub static LOSE_REPLY: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    static MAPPINGS: RefCell<Vec<Box<[u64]>>> = const { RefCell::new(Vec::new()) };
    pub static RELEASED: RefCell<Vec<(Word, Word)>> = const { RefCell::new(Vec::new()) };
    pub static FAIL_ALLOCATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub static FAIL_CAPTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub fn request_memory_create(size: Word) -> Result<Word, RequestError> {
    if FAIL_CAPTURE.with(|fail| fail.replace(false)) {
        return Err(RequestError::Transport);
    }
    gpu_mock::create(size)
}
pub fn request_shared_memory(_: Word, size: Word) -> Result<(Word, Word), RequestError> {
    if FAIL_ALLOCATION.with(|fail| fail.replace(false)) {
        return Err(RequestError::Transport);
    }
    let mut memory = vec![0u64; size.div_ceil(8)].into_boxed_slice();
    let base = memory.as_mut_ptr() as usize;
    MAPPINGS.with(|mappings| mappings.borrow_mut().push(memory));
    Ok((base, base))
}
pub fn request_mapping_release(base: Word, size: Word) -> Result<(), RequestError> {
    gpu_mock::release_if_owned(base, size);
    // Retain allocations until the test thread exits, so tests can verify the
    // other participant's mapping remains accessible after local release.
    RELEASED.with(|released| released.borrow_mut().push((base, size)));
    Ok(())
}
pub fn request_process_alive(_: Word) -> Result<bool, RequestError> {
    Ok(true)
}
pub fn request_notification_port_copy(
    _: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<(), RequestError> {
    Ok(())
}
pub mod exec {
    use super::*;
    pub fn exec_spawn_path(_: Word, _: Word, _: Word, _: Word) -> Result<Word, RequestError> {
        panic!("unexpected spawn")
    }
}
pub mod ipc {
    use super::*;
    thread_local! {
        pub static PENDING_HINT: std::cell::Cell<Word> = const { std::cell::Cell::new(0) };
    }
    pub fn preserve_interrupted_notification(identifier: Word) {
        PENDING_HINT.with(|pending| pending.set(pending.get() | identifier));
    }
    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        Ok(())
    }
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
}
pub mod gfx {
    use super::*;
    pub use crate::honoka_api as honoka;
    pub fn display_service_present(
        _: Word,
        x: Word,
        y: Word,
        width: Word,
        height: Word,
    ) -> Result<(), RequestError> {
        PRESENTED.with(|rects| {
            rects.borrow_mut().push(framebuffer::Rect::new(
                x as i32,
                y as i32,
                width as i32,
                height as i32,
            ))
        });
        Ok(())
    }
}
pub mod font {
    use super::*;
    pub struct TextRenderer;
    impl TextRenderer {
        pub fn text_width(&self, text: &[u8]) -> i32 {
            text.len() as i32 * 7
        }
        pub fn draw_title(
            &self,
            _: &framebuffer::Framebuffer,
            _: framebuffer::Rect,
            _: i32,
            _: i32,
            _: &[u8],
            _: u32,
            _: u32,
            _: u8,
        ) {
        }
    }
}

pub fn request_mapping_share(pid: Word, local: Word, bytes: Word) -> Result<Word, RequestError> {
    gpu_mock::share(pid, local, bytes)
}
