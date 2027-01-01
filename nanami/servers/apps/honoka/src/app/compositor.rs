use core::sync::atomic::{AtomicUsize, Ordering};
use nanami_runtime::Word;

use crate::background::BackgroundCache;
use crate::constants::{
    CURSOR_HEIGHT, CURSOR_WIDTH, MAX_WINDOWS, MENU_BAR_HEIGHT, SLOT_WINDOW_INPUT_NOTIFICATION_BASE,
    TITLE_BAR_HEIGHT,
};
use crate::font::TextRenderer;
use crate::framebuffer::CursorPlane;
use crate::framebuffer::{clamp_i32, compact_present_damage, intersect_rect, union_rect, Framebuffer, Rect, ScreenInfo};
use crate::info_panel::InfoPanel;
use crate::input::InputEvent;
use crate::motion_damage::MotionDamage;
use crate::profile::Profile;

#[path = "fbdev_damage.rs"]
mod fbdev_damage;
#[path = "surface.rs"]
mod surface;
use surface::{Surface, ImageView};
#[path = "images.rs"]
mod images;
#[path = "window_cursor.rs"]
mod window_cursor;
#[path = "present_windows.rs"]
mod present_windows;
#[path = "resize.rs"]
mod resize;
#[path = "shell_icon.rs"]
mod shell_icon;

const MAX_DIRTY_RECTS: usize = 256;
const MAX_INDIVIDUAL_DIRTY_RECTS: usize = 64;
const CLIENT_PADDING: i32 = 4;
const WINDOW_CORNER_RADIUS: i32 = 8;
const DRAG_OUTLINE_THICKNESS: i32 = 2;
const TITLE_BUTTON_SIZE: i32 = 14;
const TITLE_BUTTON_RIGHT_MARGIN: i32 = 10;
const TITLE_BUTTON_GAP: i32 = 8;
const TITLE_TEXT_LEFT_MARGIN: i32 = 10;
const TITLE_TEXT_Y_OFFSET: i32 = 10;
const CLOCK_TEXT_BYTES: usize = 8;
const SHELL_ICON_RECT: Rect = Rect::new(12, 4, 28, MENU_BAR_HEIGHT - 8);
const SHELL_PATH: &[u8] = b"/bin/shell";
const SHELL_PRIORITY: Word = 16;
const FULLSCREEN_KEY: Word = 0x57; // Set-1 F11, shared by PS/2 and USB input.
const TITLE_TEXT_MAX: usize = nanami_client::gfx::honoka::HONOKA_WINDOW_TITLE_BYTES;
const DEFAULT_WALLPAPER_PNM: &[u8] = include_bytes!("../../assets/wallpapers/default.pnm");
const _: () = assert!(MAX_WINDOWS <= present_windows::HINT_BITS);

#[derive(Clone, Copy)]
struct PnmImage<'a> {
    width: usize,
    height: usize,
    pixels: &'a [u8],
}

#[derive(Clone, Copy)]
struct Theme {
    background_top: u32,
    background_bottom: u32,
    menu_bar: u32,
    menu_edge: u32,
    window_body: u32,
    window_frame: u32,
    title_bar: u32,
    title_text: u32,
    accent: u32,
    cursor: u32,
    cursor_shadow: u32,
}

#[derive(Clone, Copy)]
struct Window {
    used: bool,
    owner_pid: Word,
    id: Word,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
    opacity: u8,
    surface: Surface,
    // A fixed framebuffer outlives individual fbdev mappings and image
    // slots. Native clients without a mode follow the content rectangle.
    framebuffer_mode: Option<(Word, Word)>,
    retired_fb: Option<(Word, Word)>,
    input_queue: Word,
    input_notify: Word,
    input_notify_slot: Word,
    title: [u8; TITLE_TEXT_MAX],
    title_len: usize,
    // Fullscreen restores the preceding mode, including maximized geometry.
    restore_rect: Option<Rect>,
    maximize_restore_rect: Option<Rect>,
}

impl Window {
    fn has_image(&self) -> bool {
        self.surface.image().is_some()
    }

    fn image_area(self, dirty: Rect) -> Option<Rect> {
        let image = self.surface.image()?;
        let content = self.content_rect();
        intersect_rect(Rect::new(
            content.x, content.y,
            content.width.min(image.width as i32),
            content.height.min(image.height as i32),
        ), dirty)
    }

    #[cfg(honoka_vulkan)]
    fn layer(self, area: Rect) -> Option<crate::vulkan::Layer> {
        use crate::vulkan::{Layer, Plane};
        let image = self.surface.image()?;
        let content = self.content_rect();
        let source = Plane::clipped(image.address, image.bytes, image.stride,
            (area.x - content.x) as usize, (area.y - content.y) as usize,
            area.width as usize, area.height as usize)?;
        Some(Layer { source, opacity: self.opacity })
    }

    fn visible_polled_fbdev(&self) -> bool {
        self.used && self.visible && self.surface.polled()
    }

    const EMPTY: Self = Self {
        used: false,
        owner_pid: 0,
        id: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        visible: false,
        opacity: nanami_client::gfx::honoka::HONOKA_WINDOW_OPACITY_OPAQUE,
        surface: Surface::EMPTY,
        framebuffer_mode: None,
        retired_fb: None,
        input_queue: 0,
        input_notify: 0,
        input_notify_slot: 0,
        title: [0; TITLE_TEXT_MAX],
        title_len: 0,
        restore_rect: None,
        maximize_restore_rect: None,
    };

    fn rect(self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }

    fn is_normal(self) -> bool {
        self.restore_rect.is_none() && self.maximize_restore_rect.is_none()
    }

    fn surface_extent(self) -> (Word, Word) {
        self.framebuffer_mode.unwrap_or_else(|| {
            let content = self.content_rect();
            (content.width.max(0) as Word, content.height.max(0) as Word)
        })
    }

    fn content_rect(self) -> Rect {
        if self.restore_rect.is_some() {
            return self.rect();
        }
        Rect::new(
            self.x + CLIENT_PADDING,
            self.y + TITLE_BAR_HEIGHT,
            self.width - CLIENT_PADDING * 2,
            self.height - TITLE_BAR_HEIGHT - CLIENT_PADDING,
        )
    }
}

#[cfg(honoka_vulkan)]
#[path = "composition.rs"]
mod composition;

pub struct Compositor {
    #[cfg(honoka_vulkan)]
    frame: composition::Frame,
    framebuffer: Framebuffer,
    images: images::Surfaces,
    profile: Profile,
    background: Option<BackgroundCache>,
    info_panel: InfoPanel,
    windows: [Window; MAX_WINDOWS],
    next_window_generation: Word,
    cursor_x: i32,
    cursor_y: i32,
    cursor_plane: CursorPlane,
    cursors: window_cursor::Cursors,
    dragging_window: Option<usize>,
    fbdev_poll_available: bool,
    drag_origin_x: i32,
    drag_origin_y: i32,
    drag_preview_x: i32,
    drag_preview_y: i32,
    drag_preview_width: i32,
    drag_preview_height: i32,
    resizing_edges: u8,
    drag_outline_visible: bool,
    theme: Theme,
    dirty_rects: [Rect; MAX_DIRTY_RECTS],
    dirty_count: usize,
    #[cfg(test)]
    background_pixels: core::cell::Cell<usize>,
    cursor_damage: MotionDamage,
    outline_damage: MotionDamage,
    focused_window_id: Word,
    fullscreen_key_down: bool,
    title_button_pressed: bool,
    clock_text: [u8; CLOCK_TEXT_BYTES],
    clock_len: usize,
    text: TextRenderer,
    exec_port: Word,
    exec_shm: Word,
    exec_shm_size: Word,
}

impl Compositor {
    pub fn new(
        framebuffer: Framebuffer,
        text: TextRenderer,
        exec_port: Word,
        exec_shm: Word,
        exec_shm_size: Word,
        timer_port: Word,
        theme_data: &[u8],
        desktop_info: [alloc::string::String; 4],
    ) -> Option<Self> {
        let framebuffer = framebuffer.compose_on_cpu();
        let screen = framebuffer.screen();
        let theme = parse_theme(&framebuffer, theme_data)?;
        let info_panel = InfoPanel::new(screen, &text, desktop_info);
        let background = BackgroundCache::new(&framebuffer, |canvas| {
            let full = Rect::new(0, 0, screen.width as i32, screen.height as i32);
            draw_background(canvas, screen, theme, full);
            draw_menu_bar(canvas, screen, theme, full);
            info_panel.draw(canvas, &text, full);
        });
        #[cfg(honoka_vulkan)]
        let framebuffer = {
            let mut target = framebuffer;
            match crate::vulkan::Worker::start(
                exec_port, exec_shm, exec_shm_size, timer_port, env!("NANAMI_HONOKA_RENDERER"),
            ) {
                Ok(worker) => target.vulkan = worker,
                Err(error) => nanami_runtime::println!("[honoka] Vulkan startup failed {}", error),
            }
            target
        };
        let mut this = Self {
            cursor_plane: CursorPlane::new(&framebuffer),
            cursors: window_cursor::Cursors::default(),
            framebuffer,
            #[cfg(honoka_vulkan)]
            frame: composition::Frame::new(),
            images: images::Surfaces::default(),
            profile: Profile::new(timer_port),
            background,
            info_panel,
            windows: [Window::EMPTY; MAX_WINDOWS],
            next_window_generation: 0,
            // The wallpaper logo occupies the exact screen center and is almost the same color as
            // the pointer. Start over the darker right-hand area so the cursor is visible before
            // the first mouse event arrives.
            cursor_x: (screen.width.saturating_mul(3) / 4) as i32,
            cursor_y: (screen.height / 2) as i32,
            dragging_window: None,
            fbdev_poll_available: false,
            drag_origin_x: 0,
            drag_origin_y: 0,
            drag_preview_x: 0,
            drag_preview_y: 0,
            drag_preview_width: 0,
            drag_preview_height: 0,
            resizing_edges: 0,
            drag_outline_visible: false,
            theme,
            dirty_rects: [Rect::EMPTY; MAX_DIRTY_RECTS],
            dirty_count: 0,
            #[cfg(test)]
            background_pixels: core::cell::Cell::new(0),
            cursor_damage: MotionDamage::default(),
            outline_damage: MotionDamage::default(),
            focused_window_id: 0,
            fullscreen_key_down: false,
            title_button_pressed: false,
            clock_text: *b"--:--:--",
            clock_len: CLOCK_TEXT_BYTES,
            text,
            exec_port,
            exec_shm,
            exec_shm_size,
        };
        this.dirty_count = 0;
        this.mark_dirty(this.screen_rect());
        Some(this)
    }

    #[cfg(honoka_vulkan)]
    pub fn attach_compositor(
        &mut self,
        owner: Word,
        version: Word,
        op: Word,
        count: Word,
        handle: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let worker = self.framebuffer.vulkan.as_mut()
            .ok_or(nanami_runtime::RequestError::Unsupported)?;
        if op == 0 && count == 0 {
            return worker.attach(owner, version);
        }
        if op != nanami_client::gfx::honoka::composition::REGISTER {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let result = worker.register(owner, version, count, handle)?;
        let screen = self.framebuffer.screen();
        self.mark_dirty(Rect::new(0, 0, screen.width as i32, screen.height as i32));
        Ok(result)
    }

    pub fn enable_queued_scanout(&mut self) {
        self.framebuffer.enable_queued_scanout();
    }

    pub fn scanout_delay_us(&self) -> Option<Word> {
        self.framebuffer.scanout_delay_us()
    }

    pub fn poll_scanout(&mut self) {
        if let Err(error) = self.framebuffer.poll_scanout() {
            nanami_runtime::println!("[honoka] display latch failed: {}", error);
        } else {
            self.resume_scanout_stream();
        }
    }

    pub fn retire_scanout(&mut self) {
        if let Err(error) = self.framebuffer.retire_scanout() {
            nanami_runtime::println!("[honoka] display latch failed: {}", error);
        } else {
            self.resume_scanout_stream();
        }
    }

    pub fn render_if_needed(&mut self) -> bool {
        // A display cursor does not need the primary's in-flight tiles.
        if matches!(self.cursor_plane, CursorPlane::Active(_)) {
            self.flush_cursor_motion();
        }
        #[cfg(honoka_vulkan)]
        if let Some(worker) = &mut self.framebuffer.vulkan {
            worker.drain();
            if self.frame.active() {
                // A running frame already owns its destination, even
                // when a latch arrived during the worker request.
                return self.resume_frame();
            }
        }
        // Sparse damage waits for the latched pixels it needs to repair.
        if !self.framebuffer.try_begin_repaint(&self.dirty_rects[..self.dirty_count]) {
            return false;
        }
        self.flush_motion_damage();
        if self.dirty_count == 0 {
            return false;
        }

        if self.present_scanout_stream() {
            self.dirty_count = 0;
            return false;
        }
        self.prepare_stream_composition();
        if self.framebuffer.displaying_stream() {
            // Both private desktop targets predate the external primary.
            self.dirty_rects[0] = self.screen_rect();
            self.dirty_count = 1;
        }
        let mut count = self.dirty_count;
        self.dirty_count = 0;

        if count > MAX_INDIVIDUAL_DIRTY_RECTS {
            let mut rect = self.dirty_rects[0];
            let mut i = 1usize;
            while i < count {
                rect = union_rect(rect, self.dirty_rects[i]);
                i += 1;
            }
            self.dirty_rects[0] = rect;
            count = 1;
        }

        let before = self.profile.now();
        if self.framebuffer.drawing_ahead() {
            self.profile.begin_overlap();
        }
        self.framebuffer.prepare_scanout(&self.dirty_rects[..count]);
        #[cfg(honoka_vulkan)]
        if self.framebuffer.vulkan.as_ref().is_some_and(crate::vulkan::Worker::ready) {
            self.frame.begin(&self.dirty_rects[..count], before);
            return self.resume_frame();
        }
        let mut i = 0usize;
        while i < count {
            self.render_rect(self.dirty_rects[i]);
            i += 1;
        }

        let presented = self.present_frame(count, before);
        self.finish_cursor_setup(presented);
        self.has_pending_render()
    }

    fn present_frame(&mut self, count: usize, before: Option<u64>) -> bool {
        let composited = self.profile.now();
        let ahead = self.framebuffer.drawing_ahead();
        let mut presented = true;
        let mut present_count = count;
        if self.framebuffer.merged_present() && count > self.framebuffer.present_batch_size() {
            present_count = compact_present_damage(
                &mut self.dirty_rects[..count],
                self.framebuffer.present_batch_size(),
            );
        }
        for rects in self.dirty_rects[..present_count].chunks(self.framebuffer.present_batch_size()) {
            if let Err(error) = self.framebuffer.present_composited(rects) {
                presented = false;
                nanami_runtime::println!("[honoka] display present failed: {}", error);
            } else if option_env!("NANAMI_FB_PROFILE") == Some("1") {
                self.profile.transaction_kind = self.framebuffer.transaction_kind();
            }
        }
        if presented && ahead {
            self.profile.finish_overlap();
        }
        self.profile.record(before, composited, count);
        presented
    }

    // The first successful primary commit establishes our display lease.
    // Queue any software repaint on the live damage list, never on a
    // completed Vulkan frame that will be discarded after presentation.
    fn finish_cursor_setup(&mut self, presented: bool) {
        if matches!(self.cursor_plane, CursorPlane::Pending) {
            if !presented {
                self.cursor_plane = CursorPlane::Composited;
                // The first primary frame and its pointer may both be
                // missing. Retry the full scene once with a CPU cursor.
                self.mark_dirty(self.screen_rect());
                return;
            }
            self.show_cursor();
            if matches!(self.cursor_plane, CursorPlane::Composited) {
                self.mark_dirty(self.cursor_rect());
            }
        }
    }

    pub fn process_input(&mut self, event: InputEvent) -> bool {
        if !matches!(event, InputEvent::MouseMove { .. }) {
            // A click/key can end a drag, raise a window or change focus. Keep
            // those transitions in order without drawing intermediate motion.
            self.flush_motion_damage();
        }
        match event {
            InputEvent::MouseMove { dx, dy } => self.move_cursor(dx, dy),
            InputEvent::MouseButton { code, pressed } => self.set_mouse_button(code, pressed),
            InputEvent::MouseWheel { delta } => self.scroll_front_window(delta),
            InputEvent::Key { code, pressed } => self.handle_key(code, pressed),
            InputEvent::Unknown => false,
        }
    }

    pub fn can_render_ahead(&self) -> bool {
        self.framebuffer.can_render_ahead(&self.dirty_rects[..self.dirty_count])
    }

    pub fn has_pending_render(&self) -> bool {
        self.dirty_count != 0 || self.cursor_damage.is_pending()
    }

    pub fn profile_request(
        &mut self,
        operation: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        #[cfg(honoka_vulkan)]
        if operation == nanami_client::gfx::honoka::HONOKA_PROFILE_VULKAN {
            return self.framebuffer.vulkan.as_ref()
                .and_then(crate::vulkan::Worker::counters)
                .ok_or(nanami_runtime::RequestError::Unsupported);
        }
        self.profile.request(operation)
    }

    pub fn note_input_batch(&mut self, events: usize, backlogged: bool) {
        self.profile.input_batch(events, backlogged);
    }

    pub fn note_request(&mut self) {
        self.profile.request_handled(self.has_pending_render());
    }

    #[cfg(feature = "honoka-frame-events")]
    pub fn note_graphics_notification(&mut self, present: bool, timer: bool) {
        self.profile.notification(present, timer);
    }

    #[cfg(feature = "honoka-frame-events")]
    pub fn report_frame_events(&mut self) {
        self.profile.report_frame_events();
    }

    pub fn set_clock(&mut self, hour: u8, minute: u8, second: u8) {
        let mut next = [0u8; CLOCK_TEXT_BYTES];
        write_two_digits(&mut next[0..2], hour);
        next[2] = b':';
        write_two_digits(&mut next[3..5], minute);
        next[5] = b':';
        write_two_digits(&mut next[6..8], second);

        if self.clock_text != next {
            self.clock_text = next;
            self.clock_len = CLOCK_TEXT_BYTES;
            // Retain the time for the next exposure. A hidden one-second
            // tick must not retire a fullscreen primary just to redraw it.
            let rect = self.clock_rect();
            if self.opaque_cover(rect).is_none() {
                self.mark_dirty(rect);
            }
        }
    }

    pub fn invalidate_presented_logical_framebuffer(&mut self, identifier: Word) {
        self.invalidate_presented_framebuffers(identifier, false);
    }

    pub fn invalidate_presented_framebuffers(&mut self, identifier: Word, already_polled: bool) {
        // Treat notifications as a set of hints, never as an exact window ID.
        // This also works with existing clients that mint only the low 32 bits.
        let hints = identifier & present_windows::HINT_MASK;
        for index in 0..MAX_WINDOWS {
            let window = self.windows[index];
            if window.used && (hints == 0 || window.id & hints != 0)
                && (self.dragging_window.is_none() || matches!(window.surface, Surface::Registered(_)))
                && !(already_polled && window.surface.polled())
            {
                self.drain_window_damage(index);
            }
        }
    }

    pub fn set_fbdev_poll_available(&mut self) {
        self.fbdev_poll_available = true;
    }

    pub fn fbdev_poll_available(&self) -> bool {
        self.fbdev_poll_available
    }

    pub fn has_visible_polled_fbdev(&self) -> bool {
        self.windows.iter().any(Window::visible_polled_fbdev)
    }

    pub fn poll_legacy_framebuffers(&mut self) {
        if self.dragging_window.is_none() {
            for index in 0..MAX_WINDOWS {
                if self.windows[index].visible_polled_fbdev() {
                    self.drain_window_damage(index);
                }
            }
        }
    }

    pub fn drain_presented_logical_framebuffers(&mut self) {
        if self.dragging_window.is_some() {
            return;
        }

        let mut i = 0usize;
        while i < MAX_WINDOWS {
            let window = self.windows[i];
            if window.used && window.visible && matches!(window.surface, Surface::Queue { .. }) {
                self.drain_window_damage(i);
            }
            i += 1;
        }
    }

    pub fn create_window(
        &mut self,
        owner_pid: Word,
        x: i32,
        y: i32,
        content_width: i32,
        content_height: i32,
    ) -> Result<Word, nanami_runtime::RequestError> {
        let index = self
            .find_free_window()
            .ok_or(nanami_runtime::RequestError::Unsupported)?;
        let max_content_width =
            (self.framebuffer.screen().width as i32 - CLIENT_PADDING * 2).max(1);
        let max_content_height =
            (self.framebuffer.screen().height as i32 - TITLE_BAR_HEIGHT - CLIENT_PADDING).max(1);
        let content_width = clamp_i32(content_width, 72, max_content_width);
        let content_height = clamp_i32(content_height, 32, max_content_height);
        let width = content_width.saturating_add(CLIENT_PADDING * 2);
        let height = content_height
            .saturating_add(TITLE_BAR_HEIGHT)
            .saturating_add(CLIENT_PADDING);
        let width = clamp_i32(width, 80, self.framebuffer.screen().width as i32);
        let height = clamp_i32(
            height,
            TITLE_BAR_HEIGHT + 32,
            self.framebuffer.screen().height as i32,
        );
        let input_notify_slot = self
            .available_input_notification_slot()
            .ok_or(nanami_runtime::RequestError::Unsupported)?;
        let live_hints = self
            .windows
            .iter()
            .filter(|window| window.used)
            .fold(0, |mask, window| mask | window.id);
        let (id, next_generation) =
            present_windows::allocate(self.next_window_generation, live_hints)
                .ok_or(nanami_runtime::RequestError::Unsupported)?;
        self.next_window_generation = next_generation;
        self.windows[index] = Window {
            used: true,
            owner_pid,
            id,
            x,
            y,
            width,
            height,
            visible: true,
            opacity: nanami_client::gfx::honoka::HONOKA_WINDOW_OPACITY_OPAQUE,
            surface: Surface::EMPTY,
            framebuffer_mode: None,
            retired_fb: None,
            input_queue: 0,
            input_notify: 0,
            input_notify_slot,
            title: make_default_title(id),
            title_len: default_title_len(id),
            restore_rect: None,
            maximize_restore_rect: None,
        };
        self.raise_window(index);
        self.focused_window_id = id;
        self.mark_dirty(self.windows[MAX_WINDOWS - 1].rect());
        Ok(id)
    }

    pub fn create_window_with_title(
        &mut self,
        owner_pid: Word,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        title0: Word,
        title1: Word,
    ) -> Result<Word, nanami_runtime::RequestError> {
        let id = self.create_window(owner_pid, x, y, width, height)?;
        let index = self.find_owned_window(owner_pid, id)?;
        let (title, len) = decode_title_chunks(&[title0, title1], id);
        self.windows[index].title = title;
        self.windows[index].title_len = len;
        self.mark_dirty(self.windows[index].rect());
        Ok(id)
    }

    pub fn destroy_window(
        &mut self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        self.remove_window(index);
        Ok(())
    }

    pub fn reap_dead_windows(&mut self) {
        let mut checked_pids = [0; MAX_WINDOWS];
        let mut checked_alive = [true; MAX_WINDOWS];
        let mut checked_count = 0usize;
        let mut index = 0usize;

        while index < MAX_WINDOWS {
            let window = self.windows[index];
            if !window.used {
                index += 1;
                continue;
            }

            let cached = checked_pids[..checked_count]
                .iter()
                .position(|pid| *pid == window.owner_pid);
            let alive = if let Some(cached_index) = cached {
                checked_alive[cached_index]
            } else {
                let alive = nanami_runtime::request_process_alive(window.owner_pid).unwrap_or(true);
                checked_pids[checked_count] = window.owner_pid;
                checked_alive[checked_count] = alive;
                checked_count += 1;
                alive
            };

            if !alive {
                self.remove_window(index);
            }
            index += 1;
        }
    }

    pub fn attach_logical_framebuffer(
        &mut self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if !matches!(self.windows[index].surface, Surface::Detached) {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let (width, height) = self.windows[index].surface_extent();
        let pixel_bytes = Self::pixel_bytes(width, height)?;
        let size = nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_BYTES
            .checked_add(pixel_bytes)
            .ok_or(nanami_runtime::RequestError::InvalidArgument)?;
        let (local_vaddr, peer_vaddr) = nanami_runtime::request_shared_memory(owner_pid, size)?;
        self.init_damage_queue(local_vaddr);
        self.windows[index].surface = Surface::queue(local_vaddr, width, height);
        self.clear_logical_framebuffer(
            local_vaddr + nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_BYTES,
            pixel_bytes,
        );
        self.mark_dirty(self.windows[index].rect());
        Ok((peer_vaddr, size))
    }

    pub fn attach_logical_framebuffer_to_process(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        target_pid: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        self.attach_framebuffer_to_process_mode(owner_pid, window_id, target_pid, false)
    }

    pub fn attach_framebuffer_to_process_mode(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        target_pid: Word,
        polled: bool,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if target_pid == 0 || !matches!(self.windows[index].surface, Surface::Detached)
            || (polled && !self.fbdev_poll_available)
        {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        // Reattaching a Linux fbdev mapping preserves the display mode even
        // when its viewport was resized while that mapping was detached.
        let (width, height) = self.windows[index].surface_extent();
        let pixel_bytes = Self::pixel_bytes(width, height)?;
        let (local_vaddr, peer_vaddr) =
            nanami_runtime::request_shared_memory(target_pid, pixel_bytes)?;
        self.clear_logical_framebuffer(local_vaddr, pixel_bytes);
        // Keep this outside the small compositor heap, and reclaim it with
        // the fbdev attachment. If RAM is unavailable, retain full redraws.
        let captured = nanami_runtime::request_memory_create(pixel_bytes).unwrap_or(0);
        if captured != 0 {
            self.clear_logical_framebuffer(captured, pixel_bytes);
        }
        self.windows[index].framebuffer_mode = Some((width, height));
        self.windows[index].surface = Surface::Fbdev {
            live: ImageView::packed(local_vaddr, width, height),
            capture: (captured != 0).then_some(captured),
            polled,
        };
        self.mark_dirty(self.windows[index].rect());
        Ok((peer_vaddr, pixel_bytes))
    }

    pub fn detach_logical_framebuffer(
        &mut self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        let window = self.windows[index];
        if !matches!(window.surface, Surface::Fbdev { .. }) {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let result = self.windows[index].surface.detach_fbdev();
        self.mark_dirty(window.rect());
        result
    }

    fn pixel_bytes(width: Word, height: Word) -> Result<Word, nanami_runtime::RequestError> {
        width.checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|bytes| *bytes != 0)
            .ok_or(nanami_runtime::RequestError::InvalidArgument)
    }

    pub fn set_framebuffer_mode(
        &mut self,
        owner: Word,
        id: Word,
        width: Word,
        height: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner, id)?;
        let window = &mut self.windows[index];
        if !matches!(window.surface, Surface::Detached) || width == 0 || height == 0 {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let screen = self.framebuffer.screen();
        let mode = (width.min(screen.width as Word), height.min(screen.height as Word));
        window.framebuffer_mode = Some(mode);
        Ok(mode)
    }

    pub fn window_content_size(
        &self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        let content = self.windows[index].content_rect();
        Ok((content.width.max(0) as Word, content.height.max(0) as Word))
    }

    pub fn move_window(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        x: i32,
        y: i32,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if !self.windows[index].is_normal() {
            return Ok(());
        }
        let old = self.windows[index].rect();
        self.windows[index].x = x;
        self.windows[index].y = y;
        self.mark_dirty(old);
        self.mark_dirty(self.windows[index].rect());
        Ok(())
    }

    pub fn set_window_title(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        chunk0: Word,
        chunk1: Word,
        chunk2: Word,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        let (title, len) = decode_title_chunks(&[chunk0, chunk1, chunk2], window_id);
        self.windows[index].title = title;
        self.windows[index].title_len = len;
        self.mark_dirty(self.windows[index].rect());
        Ok(())
    }

    pub fn attach_input_queue(
        &mut self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if self.windows[index].input_queue != 0 {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let size = nanami_client::input::INPUT_EVENT_QUEUE_BYTES;
        let (local_vaddr, peer_vaddr) = nanami_runtime::request_shared_memory(owner_pid, size)?;
        nanami_client::input::InputEventQueue::new(local_vaddr).init();
        self.windows[index].input_queue = local_vaddr;
        self.deliver_client_mouse_position(index);
        Ok((peer_vaddr, size))
    }

    pub fn attach_input_notification(
        &mut self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if self.windows[index].input_notify != 0 {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let slot = self.windows[index].input_notify_slot;
        if slot == 0 {
            return Err(nanami_runtime::RequestError::Unsupported);
        }
        nanami_runtime::request_notification_port_copy(
            owner_pid,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            slot,
            nanami_client::gfx::honoka::HONOKA_NOTIFICATION_INPUT | (window_id & 0xffff_ffff),
        )?;
        self.windows[index].input_notify = nanami_runtime::ipc::process_slot_descriptor(slot);
        // Attachment can follow the initial absolute sample. Arm its first
        // wake before further motion can be folded into the same position.
        let window = &self.windows[index];
        if window.framebuffer_mode.is_some()
            && !nanami_client::gfx::honoka::WindowEventQueue::new(window.input_queue).is_empty()
        {
            let _ = nanami_runtime::ipc::notification_notify(window.input_notify);
        }
        Ok(())
    }

    pub fn set_window_visible(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        visible: bool,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        if self.windows[index].visible != visible {
            self.windows[index].visible = visible;
            self.mark_dirty(self.windows[index].rect());
        }
        Ok(())
    }

    pub fn set_window_opacity(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        opacity: Word,
    ) -> Result<(), nanami_runtime::RequestError> {
        if opacity > u8::MAX as Word {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        let index = self.find_owned_window(owner_pid, window_id)?;
        let opacity = opacity as u8;
        if self.windows[index].opacity != opacity {
            self.windows[index].opacity = opacity;
            self.mark_dirty(self.windows[index].rect());
        }
        Ok(())
    }

    pub fn invalidate_logical_framebuffer(
        &mut self,
        owner_pid: Word,
        window_id: Word,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<(), nanami_runtime::RequestError> {
        let index = self.find_owned_window(owner_pid, window_id)?;
        let content = self.windows[index].content_rect();
        let dirty = Rect::new(content.x + x, content.y + y, width, height);
        self.mark_dirty(dirty);
        Ok(())
    }

    fn move_cursor(&mut self, dx: i32, dy: i32) -> bool {
        if dx == 0 && dy == 0 {
            return false;
        }

        let old_cursor = self.cursor_rect();
        let screen = self.framebuffer.screen();
        let max_x = if screen.width == 0 {
            0
        } else {
            (screen.width - 1) as i32
        };
        let max_y = if screen.height == 0 {
            0
        } else {
            (screen.height - 1) as i32
        };
        self.cursor_x = clamp_i32(self.cursor_x.saturating_add(dx), 0, max_x);
        self.cursor_y = clamp_i32(self.cursor_y.saturating_add(dy), 0, max_y);

        let new_cursor = self.cursor_rect();
        if old_cursor.x == new_cursor.x && old_cursor.y == new_cursor.y {
            return false;
        }
        self.cursor_damage.update(old_cursor, new_cursor);

        if let Some(index) = self.dragging_window {
            let old_preview = self.drag_preview_rect(index);
            if self.resizing_edges == 0 {
                self.drag_preview_x = self.cursor_x.saturating_sub(self.drag_origin_x);
                self.drag_preview_y = self.cursor_y.saturating_sub(self.drag_origin_y);
            } else {
                self.update_resize_preview(index);
            }
            let new_preview = self.drag_preview_rect(index);
            self.outline_damage.update(old_preview, new_preview);
        } else {
            if let Some(index) = self.find_window_content_at(self.cursor_x, self.cursor_y) {
                self.deliver_client_mouse_position(index);
            }
        }

        true
    }

    fn flush_motion_damage(&mut self) {
        if let Some((before, after)) = self.outline_damage.take() {
            self.mark_dirty_outline(before, DRAG_OUTLINE_THICKNESS + 1);
            self.mark_dirty_outline(after, DRAG_OUTLINE_THICKNESS + 1);
        }
        self.flush_cursor_motion();
    }

    fn show_cursor(&mut self) {
        self.cursor_plane.show(
            &self.framebuffer,
            self.cursor_x,
            self.cursor_y,
            self.theme.cursor,
            self.theme.cursor_shadow,
            self.cursors.current(),
        );
    }

    fn flush_cursor_motion(&mut self) {
        let motion = self.cursor_damage.take();
        if motion.is_none() && self.dirty_count == 0 {
            return;
        }
        // A restack, close or fullscreen transition can change the shape
        // even when there was no pointer motion.
        let before = motion.map_or_else(|| self.cursor_rect(), |(rect, _)| rect);
        let changed = self.select_cursor();
        if !changed && motion.is_none() {
            return;
        }
        let after = self.cursor_rect();
        if matches!(self.cursor_plane, CursorPlane::Composited) {
            self.mark_dirty(before);
        } else if changed && matches!(self.cursor_plane, CursorPlane::Active(_)) {
            self.show_cursor();
        } else if before.x != after.x || before.y != after.y {
            self.cursor_plane.move_to(self.cursor_x, self.cursor_y);
        }
        if matches!(self.cursor_plane, CursorPlane::Composited) {
            self.mark_dirty(after);
        }
    }

    fn set_mouse_button(&mut self, code: Word, pressed: bool) -> bool {
        if code == 1 && !pressed && self.title_button_pressed {
            self.title_button_pressed = false;
            return true;
        }
        let mut redraw_cursor = true;
        if pressed {
            let Some(index) = self.find_window_at(self.cursor_x, self.cursor_y) else {
                if code == 1 {
                    if self.point_in_shell_icon(self.cursor_x, self.cursor_y) {
                        match self.spawn_shell() {
                            Ok(pid) => {
                                nanami_runtime::println!("[honoka] shell spawned pid={}", pid);
                            }
                            Err(e) => {
                                nanami_runtime::println!("[honoka] shell spawn failed: {:?}", e);
                            }
                        }
                        self.mark_dirty(SHELL_ICON_RECT);
                        self.mark_dirty(self.cursor_rect());
                        return true;
                    }
                    if let Some(old_focus) = self.find_focused_window() {
                        let old_rect = self.windows[old_focus].rect();
                        self.focused_window_id = 0;
                        self.mark_dirty(old_rect);
                    }
                }
                return false;
            };

            let resize_edges = if code == 1 {
                self.resize_edges(index)
            } else {
                0
            };
            if resize_edges == 0
                && contains_rect(
                    self.windows[index].content_rect(),
                    self.cursor_x,
                    self.cursor_y,
                )
            {
                let window_id = self.windows[index].id;
                let old_focus = self.find_focused_window().map(|i| self.windows[i].rect());
                let old = self.windows[index].rect();
                self.raise_window(index);
                let raised = self.find_window_by_id(window_id).unwrap_or(MAX_WINDOWS - 1);
                self.focused_window_id = window_id;
                if let Some(rect) = old_focus {
                    self.mark_dirty(rect);
                }
                self.mark_dirty(old);
                self.mark_dirty(self.windows[raised].rect());
                self.deliver_client_mouse_position(raised);
                self.deliver_client_button(raised, code, true);
                self.mark_dirty(self.cursor_rect());
                return true;
            }

            if code != 1
                || (resize_edges == 0 && !self.point_in_title(index, self.cursor_x, self.cursor_y))
            {
                return false;
            }

            if resize_edges == 0 && self.point_in_close_button(index, self.cursor_x, self.cursor_y)
            {
                self.title_button_pressed = true;
                self.deliver_client_close(index);
                self.mark_dirty(self.windows[index].rect());
                self.mark_dirty(self.cursor_rect());
                return true;
            }

            if resize_edges == 0
                && contains_rect(maximize_button_rect(self.windows[index]).inflate(2), self.cursor_x, self.cursor_y)
            {
                self.title_button_pressed = true;
                let id = self.windows[index].id;
                self.raise_window(index);
                self.focused_window_id = id;
                self.toggle_maximized(MAX_WINDOWS - 1);
                return true;
            }
            if self.windows[index].maximize_restore_rect.is_some() {
                self.title_button_pressed = true;
                self.focused_window_id = self.windows[index].id;
                self.raise_window(index);
                self.mark_dirty(self.screen_rect());
                return true;
            }

            {
                let old_focus = self.find_focused_window().map(|i| self.windows[i].rect());
                let window_id = self.windows[index].id;
                self.focused_window_id = window_id;
                self.drag_origin_x = self.cursor_x.saturating_sub(self.windows[index].x);
                self.drag_origin_y = self.cursor_y.saturating_sub(self.windows[index].y);
                self.drag_preview_x = self.windows[index].x;
                self.drag_preview_y = self.windows[index].y;
                self.drag_preview_width = self.windows[index].width;
                self.drag_preview_height = self.windows[index].height;
                self.resizing_edges = resize_edges;
                let dirty = self.windows[index].rect();
                let drag_index = if index < MAX_WINDOWS - 1 {
                    self.raise_window(index);
                    self.mark_dirty(dirty);
                    self.mark_dirty(self.windows[MAX_WINDOWS - 1].rect());
                    MAX_WINDOWS - 1
                } else {
                    index
                };
                if let Some(rect) = old_focus {
                    self.mark_dirty(rect);
                }
                self.dragging_window = Some(drag_index);
                self.drag_outline_visible = true;
                self.mark_dirty_outline(
                    self.drag_preview_rect(drag_index),
                    DRAG_OUTLINE_THICKNESS + 1,
                );
                redraw_cursor = false;
            }
        } else {
            if let Some(index) = self.dragging_window {
                if code != 1 {
                    return false;
                }
                let old = self.windows[index].rect();
                let old_preview = self.drag_preview_rect(index);
                self.drag_outline_visible = false;
                if self.resizing_edges != 0 {
                    self.send_resize(index);
                } else {
                    self.windows[index].x = self.drag_preview_x;
                    self.windows[index].y = self.drag_preview_y;
                }
                let new = self.windows[index].rect();
                self.mark_dirty_outline(old_preview, DRAG_OUTLINE_THICKNESS + 1);
                self.mark_dirty(old);
                self.mark_dirty(new);
                self.dragging_window = None;
                self.resizing_edges = 0;
            } else if let Some(index) = self.find_focused_window() {
                self.deliver_client_mouse_position(index);
                self.deliver_client_button(index, code, false);
            }
        }
        if redraw_cursor {
            self.mark_dirty(self.cursor_rect());
        }
        true
    }

    fn scroll_front_window(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        if let Some(index) = self.find_window_content_at(self.cursor_x, self.cursor_y) {
            self.focused_window_id = self.windows[index].id;
            self.deliver_client_mouse_position(index);
            self.deliver_client_wheel(index, delta);
            return true;
        }
        false
    }

    fn handle_key(&mut self, code: Word, pressed: bool) -> bool {
        if code == FULLSCREEN_KEY {
            let toggle = pressed && !self.fullscreen_key_down;
            self.fullscreen_key_down = pressed;
            if toggle && self.dragging_window.is_none() {
                if let Some(index) = self.find_focused_window() {
                    self.toggle_fullscreen(index);
                }
            }
            return true;
        }
        if self.dragging_window.is_some() {
            return false;
        }

        if let Some(index) = self.find_focused_window() {
            self.deliver_client_key(index, code, pressed);
            return true;
        }
        false
    }

    fn render_rect(&self, dirty: Rect) {
        let mut budget = MAX_WINDOWS * 2;
        self.render_rect_partitioned(dirty, MAX_WINDOWS, &mut budget);
    }

    fn render_rect_partitioned(&self, dirty: Rect, upper: usize, budget: &mut usize) {
        if dirty.is_empty() { return; }
        if *budget == 0 {
            self.render_rect_unpartitioned(dirty);
            return;
        }
        // A dirty rect spanning an opaque client's content and its frame used
        // to redraw the entire background/lower windows. Isolate the covered
        // content so the existing occlusion rule can skip that work. Present
        // still receives the original dirty rect once. Revisit the uncovered
        // parts for lower opaque clients, with at most 32 splits and a depth
        // bounded by MAX_WINDOWS. Exhaustion retains ordinary composition.
        for index in (1..upper).rev() {
            let window = self.windows[index];
            if !window.used || !window.visible
                || window.opacity != nanami_client::gfx::honoka::HONOKA_WINDOW_OPACITY_OPAQUE
            { continue; }
            let Some(center) = intersect_rect(window.content_rect(), dirty) else { continue; };
            if contains_rect_fully(window.content_rect(), dirty) { break; }
            *budget -= 1;
            self.render_rect_unpartitioned(center);
            for part in dirty.outside(center) {
                self.render_rect_partitioned(part, index, budget);
            }
            return;
        }
        self.render_rect_unpartitioned(dirty);
    }

    #[cfg(test)]
    pub(crate) fn render_reference_for_test(&self) {
        self.render_rect_unpartitioned(self.screen_rect());
    }

    #[cfg(test)]
    pub(crate) fn render_region_for_test(&self, dirty: Rect, reference: bool) -> usize {
        self.background_pixels.set(0);
        if reference { self.render_rect_unpartitioned(dirty); }
        else { self.render_rect(dirty); }
        self.background_pixels.get()
    }

    #[cfg(test)]
    pub(crate) fn render_budget_for_test(&self, dirty: Rect, initial_budget: usize) -> (usize, usize) {
        self.background_pixels.set(0);
        let mut budget = initial_budget;
        self.render_rect_partitioned(dirty, MAX_WINDOWS, &mut budget);
        (self.background_pixels.get(), initial_budget - budget)
    }

    #[cfg(test)]
    pub(crate) fn render_surface_for_test(&self, id: Word, dirty: Rect, reference: bool) -> bool {
        let window = self.windows.iter().find(|w| w.used && w.id == id).copied().unwrap();
        if reference {
            draw_window_surface_unpruned(&self.framebuffer, window, self.theme, true, dirty);
        } else {
            draw_window_surface(&self.framebuffer, window, self.theme, true, dirty);
        }
        damage_misses_window_surface(window, dirty)
    }

    fn render_rect_unpartitioned(&self, dirty: Rect) {
        if dirty.is_empty() {
            return;
        }
        let first = self.render_underlay(dirty);
        for &window in &self.windows[first..] {
            if window.used && window.visible && intersects(window.rect(), dirty) {
                self.render_decoration(window, dirty);
                self.render_content(window, dirty);
            }
        }
        self.draw_overlays(dirty);
    }

    fn render_underlay(&self, dirty: Rect) -> usize {
        let theme = self.theme;
        let first_window = self.first_visible_window_for_dirty(dirty);
        if first_window == 0 {
            #[cfg(test)]
            self.background_pixels.set(self.background_pixels.get()
                + (dirty.width as usize) * (dirty.height as usize));
            if let Some(background) = &self.background {
                background.paint(&self.framebuffer, dirty);
            } else {
                draw_background(&self.framebuffer, self.framebuffer.screen(), theme, dirty);
                draw_menu_bar(&self.framebuffer, self.framebuffer.screen(), theme, dirty);
                self.info_panel.draw(&self.framebuffer, &self.text, dirty);
            }
            draw_clock(
                &self.framebuffer,
                &self.text,
                self.framebuffer.screen(),
                theme,
                dirty,
                &self.clock_text[..self.clock_len],
            );
        }

        first_window
    }

    fn render_decoration(&self, window: Window, dirty: Rect) {
        draw_window_decoration(
            &self.framebuffer, &self.text, window, self.theme,
            window.id == self.focused_window_id, dirty,
        );
    }

    fn render_content(&self, window: Window, dirty: Rect) {
        draw_window_content(&self.framebuffer, window, dirty);
    }

    fn draw_overlays(&self, dirty: Rect) {
        let theme = self.theme;
        if self.drag_outline_visible {
            if let Some(index) = self.dragging_window {
                draw_drag_outline(
                    &self.framebuffer,
                    dirty,
                    self.drag_preview_rect(index),
                    theme.accent,
                );
            }
        }

        if matches!(self.cursor_plane, CursorPlane::Composited) && intersects(self.cursor_rect(), dirty) {
            self.paint_cursor(&self.framebuffer, dirty);
        }
    }

    fn paint_cursor(&self, fb: &Framebuffer, dirty: Rect) {
        if let Some(image) = self.cursors.current() {
            image.draw(fb, self.cursor_x, self.cursor_y, dirty);
        } else {
            fb.draw_cursor(
                self.cursor_x, self.cursor_y, self.theme.cursor, self.theme.cursor_shadow, dirty,
            );
        }
    }

    fn first_visible_window_for_dirty(&self, dirty: Rect) -> usize {
        self.opaque_cover(dirty).unwrap_or(0)
    }

    fn opaque_cover(&self, dirty: Rect) -> Option<usize> {
        let mut i = MAX_WINDOWS;
        while i != 0 {
            i -= 1;
            let window = self.windows[i];
            if window.used
                && window.visible
                && window.opacity == nanami_client::gfx::honoka::HONOKA_WINDOW_OPACITY_OPAQUE
                && contains_rect_fully(window.content_rect(), dirty)
            {
                return Some(i);
            }
        }
        None
    }

    fn mark_dirty(&mut self, rect: Rect) {
        let mut clipped = clip_to_screen(rect, self.framebuffer.screen());
        if clipped.is_empty() {
            return;
        }
        // Damage is a set: a queued superset already redraws every pixel of
        // this update. Repeated client/clock notifications must not exhaust
        // the sparse queue and turn unrelated updates into a large repaint.
        if self.dirty_rects[..self.dirty_count].iter()
            .any(|queued| contains_rect_fully(*queued, clipped))
        {
            return;
        }
        let mut index = 0;
        while index < self.dirty_count {
            let queued = self.dirty_rects[index];
            let contained = contains_rect_fully(clipped, queued);
            // Same-span touching/overlapping strips have a rectangular union.
            // Do not join L shapes or fill any gap between sparse updates.
            let join = (clipped.x == queued.x && clipped.width == queued.width
                && clipped.y <= queued.y.saturating_add(queued.height) && queued.y <= clipped.y.saturating_add(clipped.height))
                || (clipped.y == queued.y && clipped.height == queued.height
                    && clipped.x <= queued.x.saturating_add(queued.width) && queued.x <= clipped.x.saturating_add(clipped.width));
            if contained || join {
                if join {
                    clipped = union_rect(clipped, queued);
                }
                self.dirty_rects.copy_within(index + 1..self.dirty_count, index);
                self.dirty_count -= 1;
                if join {
                    // The expanded strip can now connect to an earlier entry.
                    index = 0;
                }
            } else {
                index += 1;
            }
        }
        if self.dirty_count >= MAX_DIRTY_RECTS {
            self.dirty_count = 0;
            self.dirty_rects[0] = self.screen_rect();
            self.dirty_count = 1;
            return;
        }
        self.dirty_rects[self.dirty_count] = clipped;
        self.dirty_count += 1;
    }

    #[cfg(test)]
    pub(crate) fn queue_damage_for_test(&mut self, rect: Rect, reference: bool) {
        if !reference {
            self.mark_dirty(rect);
            return;
        }
        let clipped = clip_to_screen(rect, self.framebuffer.screen());
        if clipped.is_empty() {
            return;
        }
        if self.dirty_count >= MAX_DIRTY_RECTS {
            self.dirty_rects[0] = self.screen_rect();
            self.dirty_count = 1;
            return;
        }
        self.dirty_rects[self.dirty_count] = clipped;
        self.dirty_count += 1;
    }

    #[cfg(test)]
    pub(crate) fn pending_damage_for_test(&self) -> &[Rect] {
        &self.dirty_rects[..self.dirty_count]
    }

    fn mark_dirty_outline(&mut self, rect: Rect, thickness: i32) {
        if rect.is_empty() || thickness <= 0 {
            return;
        }

        let t = thickness;
        let span_w = rect.width + t * 2;
        let span_h = rect.height + t * 2;
        let line = t * 2;
        self.mark_dirty(Rect::new(rect.x - t, rect.y - t, span_w, line));
        self.mark_dirty(Rect::new(
            rect.x - t,
            rect.y + rect.height - t,
            span_w,
            line,
        ));
        self.mark_dirty(Rect::new(rect.x - t, rect.y - t, line, span_h));
        self.mark_dirty(Rect::new(rect.x + rect.width - t, rect.y - t, line, span_h));
    }

    fn cursor_rect(&self) -> Rect {
        if let Some(image) = self.cursors.current() {
            return image.bounds(self.cursor_x, self.cursor_y);
        }
        Rect::new(self.cursor_x, self.cursor_y, CURSOR_WIDTH, CURSOR_HEIGHT).inflate(1)
    }

    fn clock_rect(&self) -> Rect {
        let screen = self.framebuffer.screen();
        Rect::new(screen.width as i32 - 98, 0, 92, MENU_BAR_HEIGHT)
    }

    fn screen_rect(&self) -> Rect {
        let screen = self.framebuffer.screen();
        Rect::new(0, 0, screen.width as i32, screen.height as i32)
    }

    fn drag_preview_rect(&self, index: usize) -> Rect {
        let _ = index;
        Rect::new(
            self.drag_preview_x,
            self.drag_preview_y,
            self.drag_preview_width,
            self.drag_preview_height,
        )
    }

    fn find_free_window(&self) -> Option<usize> {
        let mut i = 0usize;
        while i < MAX_WINDOWS {
            if !self.windows[i].used {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn available_input_notification_slot(&self) -> Option<Word> {
        let mut offset = 0usize;
        while offset < MAX_WINDOWS {
            let slot = SLOT_WINDOW_INPUT_NOTIFICATION_BASE + offset as Word;
            if !self
                .windows
                .iter()
                .any(|window| window.used && window.input_notify_slot == slot)
            {
                return Some(slot);
            }
            offset += 1;
        }
        None
    }

    fn find_owned_window(
        &self,
        owner_pid: Word,
        window_id: Word,
    ) -> Result<usize, nanami_runtime::RequestError> {
        let mut i = 0usize;
        while i < MAX_WINDOWS {
            let window = self.windows[i];
            if window.used && window.id == window_id && window.owner_pid == owner_pid {
                return Ok(i);
            }
            i += 1;
        }
        Err(nanami_runtime::RequestError::InvalidArgument)
    }

    fn find_window_at(&self, x: i32, y: i32) -> Option<usize> {
        let mut i = MAX_WINDOWS;
        while i > 0 {
            i -= 1;
            let w = self.windows[i];
            if w.used && w.visible && (contains_rounded_rect(w.rect(), x, y)
                || (w.restore_rect.is_some() && contains_rect(w.rect(), x, y))) {
                return Some(i);
            }
        }
        None
    }

    fn point_in_title(&self, index: usize, x: i32, y: i32) -> bool {
        let w = self.windows[index];
        w.used
            && w.visible
            && w.restore_rect.is_none()
            && contains_rounded_rect(w.rect(), x, y)
            && x >= w.x
            && x < w.x + w.width
            && y >= w.y
            && y < w.y + TITLE_BAR_HEIGHT
    }

    fn point_in_close_button(&self, index: usize, x: i32, y: i32) -> bool {
        let w = self.windows[index];
        w.used && w.visible && contains_rect(close_button_rect(w).inflate(2), x, y)
    }

    fn point_in_shell_icon(&self, x: i32, y: i32) -> bool {
        contains_rect(SHELL_ICON_RECT, x, y)
    }

    fn spawn_shell(&self) -> Result<Word, nanami_runtime::RequestError> {
        if self.exec_shm == 0 || SHELL_PATH.len() > self.exec_shm_size as usize {
            return Err(nanami_runtime::RequestError::InvalidArgument);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                SHELL_PATH.as_ptr(),
                self.exec_shm as *mut u8,
                SHELL_PATH.len(),
            );
        }
        nanami_client::exec::exec_spawn_path(
            self.exec_port,
            0,
            SHELL_PATH.len() as Word,
            SHELL_PRIORITY,
        )
    }

    fn find_window_content_at(&self, x: i32, y: i32) -> Option<usize> {
        let mut i = MAX_WINDOWS;
        while i > 0 {
            i -= 1;
            let w = self.windows[i];
            if w.used
                && w.visible
                && contains_rect(w.content_rect(), x, y)
                && (w.restore_rect.is_some() || contains_rounded_rect(w.rect(), x, y))
            {
                return Some(i);
            }
        }
        None
    }

    fn find_window_by_id(&self, window_id: Word) -> Option<usize> {
        let mut i = 0usize;
        while i < MAX_WINDOWS {
            let window = self.windows[i];
            if window.used && window.id == window_id {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn raise_window(&mut self, index: usize) {
        if index >= MAX_WINDOWS - 1 {
            return;
        }
        let selected = self.windows[index];
        let mut i = index;
        while i + 1 < MAX_WINDOWS {
            self.windows[i] = self.windows[i + 1];
            i += 1;
        }
        self.windows[MAX_WINDOWS - 1] = selected;
    }

    fn find_focused_window(&self) -> Option<usize> {
        if self.focused_window_id == 0 {
            return None;
        }
        self.find_window_by_id(self.focused_window_id)
    }

    fn deliver_client_mouse_position(&self, index: usize) {
        let window = self.windows[index];
        let content = window.content_rect();
        // Rendering crops a fixed backing framebuffer; it does not scale it
        // when only the viewport is resized. Input must use that same extent.
        let mut width = content.width;
        let mut height = content.height;
        if let Some(image) = window.surface.image() {
            width = width.min(image.width as i32);
            height = height.min(image.height as i32);
        }
        let local_x = clamp_i32(self.cursor_x - content.x, 0, width.saturating_sub(1));
        let local_y = clamp_i32(self.cursor_y - content.y, 0, height.saturating_sub(1));
        let packed = nanami_client::input::pack_input_event(
            nanami_client::input::INPUT_EVENT_KIND_MOUSE_MOVE,
            0,
            clamp_i16(local_x),
            clamp_i16(local_y),
            nanami_client::gfx::honoka::HONOKA_INPUT_FLAG_ABSOLUTE,
        );
        self.deliver_client_event(index, packed);
    }

    fn deliver_client_button(&self, index: usize, code: Word, pressed: bool) {
        let packed = nanami_client::input::pack_input_event(
            nanami_client::input::INPUT_EVENT_KIND_MOUSE_BUTTON,
            code,
            if pressed { 1 } else { 0 },
            0,
            0,
        );
        self.deliver_client_event(index, packed);
    }

    fn deliver_client_wheel(&self, index: usize, delta: i32) {
        let packed = nanami_client::input::pack_input_event(
            nanami_client::input::INPUT_EVENT_KIND_MOUSE_WHEEL,
            0,
            clamp_i16(delta),
            0,
            0,
        );
        self.deliver_client_event(index, packed);
    }

    fn deliver_client_key(&self, index: usize, code: Word, pressed: bool) {
        let packed = nanami_client::input::pack_input_event(
            nanami_client::input::INPUT_EVENT_KIND_KEY,
            code,
            if pressed { 1 } else { 0 },
            0,
            0,
        );
        self.deliver_client_event(index, packed);
    }

    fn deliver_client_close(&self, index: usize) {
        let packed = nanami_client::input::pack_input_event(
            nanami_client::input::INPUT_EVENT_KIND_WINDOW_CLOSE,
            0,
            0,
            0,
            0,
        );
        self.deliver_client_event(index, packed);
    }

    fn deliver_client_event(&self, index: usize, packed: Word) {
        let window = self.windows[index];
        if window.input_queue == 0 {
            return;
        }
        let mut queue = nanami_client::gfx::honoka::WindowEventQueue::new(window.input_queue);
        if !queue.publish(packed, window.framebuffer_mode.is_some()) {
            return;
        }
        let before = if packed & 255 == nanami_client::input::INPUT_EVENT_KIND_KEY {
            nanami_runtime::diagnostics::stamp()
        } else {
            None
        };
        let mut errors = 0;
        if window.input_notify != 0 {
            errors +=
                usize::from(nanami_runtime::ipc::notification_notify(window.input_notify).is_err());
        }
        if packed & 255 == nanami_client::input::INPUT_EVENT_KIND_KEY {
            nanami_runtime::diagnostics::keys(
                nanami_runtime::diagnostics::InputStage::Window,
                1,
                packed >> 56,
                before,
                errors,
                usize::from(window.input_notify != 0),
            );
        }
    }

    fn clear_logical_framebuffer(&self, local_vaddr: Word, size: Word) {
        let theme = self.theme;
        let mut offset = 0usize;
        while offset + 4 <= size {
            unsafe {
                core::ptr::write_volatile((local_vaddr + offset) as *mut u32, theme.window_body);
            }
            offset += 4;
        }
    }

    fn remove_window(&mut self, index: usize) {
        let window = self.windows[index];
        if !window.used {
            return;
        }

        if self.focused_window_id == window.id {
            self.focused_window_id = 0;
        }
        if self.dragging_window == Some(index) {
            self.dragging_window = None;
            self.drag_outline_visible = false;
        }

        self.windows[index] = Window::EMPTY;
        self.remove_cursor(window.id);
        if let Some((base, bytes)) = window.retired_fb {
            let _ = nanami_runtime::request_mapping_release(base, bytes);
        }
        if matches!(window.surface, Surface::Registered(_)) {
            self.images.remove(window.id);
        }
        window.surface.close();
        if window.input_queue != 0 {
            let _ = nanami_runtime::request_mapping_release(
                window.input_queue,
                nanami_client::input::INPUT_EVENT_QUEUE_BYTES,
            );
        }
        self.mark_dirty(window.rect());
        self.mark_dirty(self.cursor_rect());
    }

    fn init_damage_queue(&self, base: Word) {
        write_word(
            base,
            0,
            nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_MAGIC,
        );
        write_word(
            base,
            1,
            nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_CAPACITY as Word,
        );
        write_word(base, 2, 0);
        write_word(base, 3, 0);
        write_word(base, 4, 0);
    }

    fn drain_window_damage(&mut self, index: usize) {
        let window = self.windows[index];
        if matches!(window.surface, Surface::Registered(_)) {
            self.acquire_stream(index);
            return;
        }
        if !window.visible {
            return;
        }
        let content = window.content_rect();
        if let Surface::Fbdev { live, capture, .. } = window.surface {
            let Some(capture) = capture else {
                self.mark_dirty(content);
                return;
            };
            // Only changed tiles are composed/presented. Reading the stable
            // capture during rendering also closes the compare/draw race.
            #[cfg(feature = "honoka-frame-events")]
            self.profile.fbdev_scan();
            let before = self.profile.now();
            unsafe {
                fbdev_damage::capture(
                    live.address,
                    capture,
                    live.stride / 4,
                    live.width.min(content.width.max(0) as usize),
                    live.height.min(content.height.max(0) as usize),
                    |rect| {
                        #[cfg(feature = "honoka-frame-events")]
                        self.profile.damage_rectangle();
                        self.mark_dirty(Rect::new(
                            content.x + rect.x,
                            content.y + rect.y,
                            rect.width,
                            rect.height,
                        ))
                    },
                );
            }
            self.profile.record_capture(before);
            return;
        }
        let Surface::Queue { base: queue, .. } = window.surface else {
            return;
        };
        if read_word(queue, 4) != 0 {
            let entry = nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_HEADER_WORDS;
            let rect = Rect::new(
                read_word(queue, entry) as i32,
                read_word(queue, entry + 1) as i32,
                read_word(queue, entry + 2) as i32,
                read_word(queue, entry + 3) as i32,
            );
            write_word(queue, 4, 0);
            if let Some(clipped) = intersect_rect(
                Rect::new(
                    content.x + rect.x,
                    content.y + rect.y,
                    rect.width,
                    rect.height,
                ),
                content,
            ) {
                self.mark_dirty(clipped);
            } else {
                self.mark_dirty(content);
            }
        }
        let mut drained = 0usize;
        while drained < nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_CAPACITY {
            let Some(rect) = pop_damage_rect(queue) else {
                break;
            };
            if let Some(clipped) = intersect_rect(
                Rect::new(
                    content.x + rect.x,
                    content.y + rect.y,
                    rect.width,
                    rect.height,
                ),
                content,
            ) {
                // Retain sparse client updates and unrelated cursor/clock
                // damage. A bounding box can repaint nearly the whole screen
                // when only opposite corners changed. The ordinary bounded
                // damage set already handles overlap and queue pressure.
                self.mark_dirty(clipped);
            }
            drained += 1;
        }
    }
}

fn pop_damage_rect(base: Word) -> Option<Rect> {
    if read_word(base, 0) != nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_MAGIC {
        return None;
    }
    let capacity = read_word(base, 1) as usize;
    if capacity == 0 || capacity > nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_CAPACITY {
        return None;
    }
    let head = (read_word(base, 2) as usize) % capacity;
    let tail = (read_word(base, 3) as usize) % capacity;
    if head == tail {
        return None;
    }
    let entry = nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_HEADER_WORDS
        + head * nanami_client::gfx::honoka::HONOKA_DAMAGE_ENTRY_WORDS;
    let rect = Rect::new(
        read_word(base, entry) as i32,
        read_word(base, entry + 1) as i32,
        read_word(base, entry + 2) as i32,
        read_word(base, entry + 3) as i32,
    );
    write_word(base, 2, ((head + 1) % capacity) as Word);
    Some(rect)
}

fn contains_rect(rect: Rect, x: i32, y: i32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

fn contains_rect_fully(outer: Rect, inner: Rect) -> bool {
    !outer.is_empty()
        && !inner.is_empty()
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x.saturating_add(inner.width) <= outer.x.saturating_add(outer.width)
        && inner.y.saturating_add(inner.height) <= outer.y.saturating_add(outer.height)
}

fn contains_rounded_rect(rect: Rect, x: i32, y: i32) -> bool {
    rounded_row_span(rect, WINDOW_CORNER_RADIUS, y).is_some_and(|(x0, x1)| x >= x0 && x < x1)
}

fn rounded_row_span(rect: Rect, radius: i32, y: i32) -> Option<(i32, i32)> {
    if rect.is_empty() || y < rect.y || y >= rect.y.saturating_add(rect.height) {
        return None;
    }
    let radius = radius.max(0).min(rect.width / 2).min(rect.height / 2);
    if radius <= 1 {
        return Some((rect.x, rect.x.saturating_add(rect.width)));
    }

    let row = y - rect.y;
    let edge_distance = row.min(rect.height - 1 - row);
    if edge_distance >= radius {
        return Some((rect.x, rect.x.saturating_add(rect.width)));
    }

    let circle_radius = radius - 1;
    let dy = circle_radius - edge_distance;
    let mut inset = 0;
    while inset < radius {
        let dx = circle_radius - inset;
        if dx * dx + dy * dy <= circle_radius * circle_radius {
            break;
        }
        inset += 1;
    }
    Some((
        rect.x.saturating_add(inset),
        rect.x.saturating_add(rect.width).saturating_sub(inset),
    ))
}

fn clamp_i16(value: i32) -> i16 {
    clamp_i32(value, i16::MIN as i32, i16::MAX as i32) as i16
}

fn read_word(base: Word, index: usize) -> Word {
    unsafe {
        let ptr = (base as usize + word_offset(index) as usize) as *const AtomicUsize;
        (*ptr).load(Ordering::SeqCst) as Word
    }
}

fn write_word(base: Word, index: usize, value: Word) {
    unsafe {
        let ptr = (base as usize + word_offset(index) as usize) as *const AtomicUsize;
        (*ptr).store(value as usize, Ordering::SeqCst);
    }
}

const fn word_offset(index: usize) -> Word {
    (index * core::mem::size_of::<Word>()) as Word
}

fn draw_background(framebuffer: &Framebuffer, screen: ScreenInfo, theme: Theme, dirty: Rect) {
    draw_wallpaper(framebuffer, screen, theme, dirty);
    let under_menu = Rect::new(0, 0, screen.width as i32, MENU_BAR_HEIGHT);
    if let Some(r) = intersect_rect(under_menu, dirty) {
        framebuffer.fill_rect_clip(r, theme.background_bottom);
    }
}

fn draw_wallpaper(framebuffer: &Framebuffer, screen: ScreenInfo, theme: Theme, dirty: Rect) {
    let desktop = Rect::new(
        0,
        MENU_BAR_HEIGHT,
        screen.width as i32,
        screen.height as i32 - MENU_BAR_HEIGHT,
    );
    let Some(area) = intersect_rect(desktop, dirty) else {
        return;
    };

    if let Some(image) = parse_pnm_p6(DEFAULT_WALLPAPER_PNM) {
        draw_scaled_pnm(framebuffer, desktop, area, image);
        return;
    }

    let height = (screen.height as i32 - MENU_BAR_HEIGHT).max(1);
    let mut y = area.y;
    while y < area.y + area.height {
        let t = (((y - MENU_BAR_HEIGHT) * 255) / height) as u8;
        let base = mix_color(theme.background_top, theme.background_bottom, t);
        framebuffer.fill_rect_clip(Rect::new(area.x, y, area.width, 1), base);
        y += 1;
    }

    let glow = framebuffer.color(126, 97, 61);
    draw_wallpaper_disc(
        framebuffer,
        dirty,
        screen.width as i32 - 220,
        MENU_BAR_HEIGHT + 160,
        180,
        glow,
    );

    let stripe = mix_color(theme.background_bottom, theme.accent, 80);
    let mut x = -(screen.height as i32);
    while x < screen.width as i32 {
        draw_wallpaper_stripe(
            framebuffer,
            dirty,
            x,
            MENU_BAR_HEIGHT,
            screen.height as i32,
            stripe,
        );
        x += 220;
    }
}

fn parse_pnm_p6(data: &[u8]) -> Option<PnmImage<'_>> {
    let mut index = 0usize;
    let magic = next_pnm_token(data, &mut index)?;
    if magic != b"P6" {
        return None;
    }
    let width = parse_usize_token(next_pnm_token(data, &mut index)?)?;
    let height = parse_usize_token(next_pnm_token(data, &mut index)?)?;
    let max_value = parse_usize_token(next_pnm_token(data, &mut index)?)?;
    if width == 0 || height == 0 || max_value != 255 {
        return None;
    }
    if index >= data.len() || !is_pnm_space(data[index]) {
        return None;
    }
    index += 1;
    let bytes = width.checked_mul(height)?.checked_mul(3)?;
    if index.checked_add(bytes)? > data.len() {
        return None;
    }
    Some(PnmImage {
        width,
        height,
        pixels: &data[index..index + bytes],
    })
}

fn next_pnm_token<'a>(data: &'a [u8], index: &mut usize) -> Option<&'a [u8]> {
    skip_pnm_space_and_comments(data, index);
    let start = *index;
    while *index < data.len() && !is_pnm_space(data[*index]) && data[*index] != b'#' {
        *index += 1;
    }
    if *index == start {
        return None;
    }
    Some(&data[start..*index])
}

fn skip_pnm_space_and_comments(data: &[u8], index: &mut usize) {
    loop {
        skip_pnm_space(data, index);
        if *index >= data.len() || data[*index] != b'#' {
            return;
        }
        while *index < data.len() && data[*index] != b'\n' {
            *index += 1;
        }
    }
}

fn skip_pnm_space(data: &[u8], index: &mut usize) {
    while *index < data.len() && is_pnm_space(data[*index]) {
        *index += 1;
    }
}

fn is_pnm_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t')
}

fn parse_usize_token(token: &[u8]) -> Option<usize> {
    let mut value = 0usize;
    if token.is_empty() {
        return None;
    }
    let mut i = 0usize;
    while i < token.len() {
        let digit = token[i].wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(digit as usize)?;
        i += 1;
    }
    Some(value)
}

fn draw_scaled_pnm(framebuffer: &Framebuffer, desktop: Rect, dirty: Rect, image: PnmImage<'_>) {
    let dst_w = desktop.width.max(1) as usize;
    let dst_h = desktop.height.max(1) as usize;
    let mut y = dirty.y;
    while y < dirty.y + dirty.height {
        let rel_y = y.saturating_sub(desktop.y) as usize;
        let src_y = rel_y.saturating_mul(image.height) / dst_h;
        if image.width == dst_w && dirty.width > 0 && dirty.x >= desktop.x {
            let row = src_y.checked_mul(image.width)
                .and_then(|row| row.checked_add((dirty.x - desktop.x) as usize))
                .and_then(|pixel| pixel.checked_mul(3))
                .and_then(|start| (dirty.width as usize).checked_mul(3)
                    .and_then(|len| start.checked_add(len).map(|end| (start, end))))
                .and_then(|(start, end)| image.pixels.get(start..end));
            if let Some(row) = row {
                if framebuffer.blit_rgb24_row(dirty.x, y, row) {
                    y += 1;
                    continue;
                }
            }
        }
        let mut x = dirty.x;
        while x < dirty.x + dirty.width {
            let rel_x = x.saturating_sub(desktop.x) as usize;
            let src_x = rel_x.saturating_mul(image.width) / dst_w;
            let src = src_y
                .saturating_mul(image.width)
                .saturating_add(src_x)
                .saturating_mul(3);
            if src + 2 < image.pixels.len() {
                let color = framebuffer.color(
                    image.pixels[src],
                    image.pixels[src + 1],
                    image.pixels[src + 2],
                );
                framebuffer.put_pixel(x, y, color);
            }
            x += 1;
        }
        y += 1;
    }
}

#[cfg(test)]
pub(crate) fn draw_pnm_for_test(framebuffer: &Framebuffer, desktop: Rect, dirty: Rect,
    width: usize, height: usize, pixels: &[u8])
{
    draw_scaled_pnm(framebuffer, desktop, dirty, PnmImage { width, height, pixels });
}

fn draw_wallpaper_disc(
    framebuffer: &Framebuffer,
    dirty: Rect,
    cx: i32,
    cy: i32,
    radius: i32,
    color: u32,
) {
    let mut band = 0;
    while band < radius {
        let width = radius - band;
        let y0 = cy - band;
        let y1 = cy + band;
        fill_clipped(framebuffer, dirty, cx - width, y0, width * 2, 1, color);
        fill_clipped(framebuffer, dirty, cx - width, y1, width * 2, 1, color);
        band += 8;
    }
}

fn draw_wallpaper_stripe(
    framebuffer: &Framebuffer,
    dirty: Rect,
    x: i32,
    y: i32,
    height: i32,
    color: u32,
) {
    let mut row = 0;
    while row < height {
        fill_clipped(framebuffer, dirty, x + row, y + row, 42, 2, color);
        row += 18;
    }
}

fn draw_menu_bar(framebuffer: &Framebuffer, screen: ScreenInfo, theme: Theme, dirty: Rect) {
    let bar = Rect::new(0, 0, screen.width as i32, MENU_BAR_HEIGHT);
    let Some(r) = intersect_rect(bar, dirty) else {
        return;
    };
    framebuffer.fill_rect_clip(r, theme.menu_bar);
    fill_clipped(
        framebuffer,
        dirty,
        0,
        MENU_BAR_HEIGHT - 1,
        screen.width as i32,
        1,
        theme.menu_edge,
    );
    shell_icon::draw(framebuffer, dirty, theme);
}

fn draw_clock(
    framebuffer: &Framebuffer,
    text: &TextRenderer,
    screen: ScreenInfo,
    theme: Theme,
    dirty: Rect,
    clock_text: &[u8],
) {
    let rect = Rect::new(screen.width as i32 - 98, 0, 92, MENU_BAR_HEIGHT);
    let Some(clock_dirty) = intersect_rect(rect, dirty) else {
        return;
    };
    framebuffer.fill_rect_clip(clock_dirty, theme.menu_bar);
    text.draw_title(
        framebuffer,
        clock_dirty,
        rect.x + 8,
        8,
        clock_text,
        theme.title_text,
        theme.menu_bar,
        u8::MAX,
    );
}

fn write_two_digits(dst: &mut [u8], value: u8) {
    let v = value.min(99);
    dst[0] = b'0' + (v / 10);
    dst[1] = b'0' + (v % 10);
}

fn draw_window_decoration(
    framebuffer: &Framebuffer,
    text: &TextRenderer,
    window: Window,
    theme: Theme,
    active: bool,
    dirty: Rect,
) {
    let Some(area) = intersect_rect(window.rect(), dirty) else {
        return;
    };
    if window.restore_rect.is_some() {
        if !damage_misses_window_surface(window, area) {
            fill_clipped_alpha(framebuffer, area, area.x, area.y, area.width, area.height,
                framebuffer.color(0, 0, 0), window.opacity);
        }
        return;
    }
    draw_window_surface(framebuffer, window, theme, active, area);
    let title_clip = Rect::new(
        window.x + TITLE_TEXT_LEFT_MARGIN,
        window.y + 6,
        maximize_button_rect(window).x - window.x - TITLE_TEXT_LEFT_MARGIN - TITLE_BUTTON_GAP,
        TITLE_BAR_HEIGHT - 8,
    );
    if let Some(title_dirty) = intersect_rect(title_clip, dirty) {
        text.draw_title(
            framebuffer,
            title_dirty,
            window.x + 12,
            window.y + TITLE_TEXT_Y_OFFSET,
            &window.title[..window.title_len],
            theme.title_text,
            theme.title_bar,
            window.opacity,
        );
    }
    draw_close_button(framebuffer, dirty, window, theme.title_text);
    draw_maximize_button(framebuffer, dirty, window, theme.title_text);

    let content = window.content_rect();
    if !window.has_image() {
        fill_clipped_alpha(
            framebuffer,
            dirty,
            content.x + 18,
            content.y + 20,
            content.width - 36,
            3,
            theme.title_text,
            window.opacity,
        );
        fill_clipped_alpha(
            framebuffer,
            dirty,
            content.x + 18,
            content.y + 38,
            content.width - 84,
            3,
            theme.title_text,
            window.opacity,
        );
        fill_clipped_alpha(
            framebuffer,
            dirty,
            content.x + 18,
            content.y + 56,
            content.width - 140,
            3,
            theme.title_text,
            window.opacity,
        );
    }
}

fn close_button_rect(window: Window) -> Rect {
    Rect::new(
        window.x + window.width - TITLE_BUTTON_RIGHT_MARGIN - TITLE_BUTTON_SIZE,
        window.y + (TITLE_BAR_HEIGHT - TITLE_BUTTON_SIZE) / 2,
        TITLE_BUTTON_SIZE,
        TITLE_BUTTON_SIZE,
    )
}

fn maximize_button_rect(window: Window) -> Rect {
    let close = close_button_rect(window);
    Rect::new(close.x - TITLE_BUTTON_GAP - TITLE_BUTTON_SIZE, close.y,
        TITLE_BUTTON_SIZE, TITLE_BUTTON_SIZE)
}

fn draw_maximize_button(framebuffer: &Framebuffer, dirty: Rect, window: Window, color: u32) {
    let button = maximize_button_rect(window);
    let icon = if window.maximize_restore_rect.is_some() {
        // Exposed top/right edges of the rear window, then the front outline.
        fill_clipped_alpha(framebuffer, dirty, button.x + 5, button.y + 2, 7, 1, color, window.opacity);
        fill_clipped_alpha(framebuffer, dirty, button.x + 11, button.y + 2, 1, 7, color, window.opacity);
        Rect::new(button.x + 2, button.y + 5, 7, 7)
    } else {
        Rect::new(button.x + 3, button.y + 3, 8, 8)
    };
    for edge in [
        Rect::new(icon.x, icon.y, icon.width, 1),
        Rect::new(icon.x, icon.y + icon.height - 1, icon.width, 1),
        Rect::new(icon.x, icon.y, 1, icon.height),
        Rect::new(icon.x + icon.width - 1, icon.y, 1, icon.height),
    ] {
        fill_clipped_alpha(framebuffer, dirty, edge.x, edge.y, edge.width, edge.height, color, window.opacity);
    }
}

fn draw_close_button(framebuffer: &Framebuffer, dirty: Rect, window: Window, color: u32) {
    let rect = close_button_rect(window);
    let arm = rect.width.saturating_sub(6);
    let mut offset = 0i32;
    while offset < arm {
        fill_clipped_alpha(
            framebuffer,
            dirty,
            rect.x + 3 + offset,
            rect.y + 3 + offset,
            2,
            2,
            color,
            window.opacity,
        );
        fill_clipped_alpha(
            framebuffer,
            dirty,
            rect.x + rect.width - 5 - offset,
            rect.y + 3 + offset,
            2,
            2,
            color,
            window.opacity,
        );
        offset += 1;
    }
}

fn draw_window_surface(
    framebuffer: &Framebuffer,
    window: Window,
    theme: Theme,
    active: bool,
    dirty: Rect,
) {
    if damage_misses_window_surface(window, dirty) {
        return;
    }
    draw_window_surface_unpruned(framebuffer, window, theme, active, dirty);
}

fn damage_misses_window_surface(window: Window, dirty: Rect) -> bool {
    let Some(image) = window.surface.image() else { return false };
    let content = window.content_rect();
    let populated = Rect::new(content.x, content.y,
        content.width.min(image.width as i32),
        content.height.min(image.height as i32));
    if !contains_rect_fully(populated, dirty) {
        return false;
    }
    if window.restore_rect.is_some() {
        return true;
    }
    let outer = window.rect();
    let inner = Rect::new(outer.x + 2, outer.y + 2, outer.width - 4, outer.height - 4);
    // Rounded row spans widen towards the middle. The two endpoint rows
    // therefore bound every intervening row, including short rounded windows.
    for y in [dirty.y, dirty.y.saturating_add(dirty.height).saturating_sub(1)] {
        let Some((x0, x1)) = rounded_row_span(inner, WINDOW_CORNER_RADIUS - 2, y) else {
            return false;
        };
        if dirty.x < x0 || dirty.x.saturating_add(dirty.width) > x1 {
            return false;
        }
    }
    true
}

fn draw_window_surface_unpruned(
    framebuffer: &Framebuffer,
    window: Window,
    theme: Theme,
    active: bool,
    dirty: Rect,
) {
    let outer = window.rect();
    let inner = Rect::new(outer.x + 2, outer.y + 2, outer.width - 4, outer.height - 4);
    let content = window.content_rect();
    let border = if active {
        theme.accent
    } else {
        theme.window_frame
    };
    let mut y = dirty.y;
    while y < dirty.y.saturating_add(dirty.height) {
        let Some((outer_x0, outer_x1)) = rounded_row_span(outer, WINDOW_CORNER_RADIUS, y) else {
            y += 1;
            continue;
        };
        let Some((inner_x0, inner_x1)) =
            rounded_row_span(inner, WINDOW_CORNER_RADIUS.saturating_sub(2), y)
        else {
            fill_window_span(
                framebuffer,
                dirty,
                y,
                outer_x0,
                outer_x1,
                border,
                window.opacity,
            );
            y += 1;
            continue;
        };

        fill_window_span(
            framebuffer,
            dirty,
            y,
            outer_x0,
            inner_x0,
            border,
            window.opacity,
        );
        fill_window_span(
            framebuffer,
            dirty,
            y,
            inner_x1,
            outer_x1,
            border,
            window.opacity,
        );
        if y >= content.y && y < content.y.saturating_add(content.height) {
            fill_window_span(
                framebuffer,
                dirty,
                y,
                inner_x0,
                content.x,
                theme.window_body,
                window.opacity,
            );
            let empty_start = match window.surface.image() {
                Some(image) if y < content.y + image.height as i32 =>
                    (content.x + image.width as i32).min(content.x + content.width),
                _ => content.x,
            };
            if empty_start < content.x + content.width {
                fill_window_span(
                    framebuffer,
                    dirty,
                    y,
                    empty_start,
                    content.x.saturating_add(content.width),
                    darken(theme.window_body),
                    window.opacity,
                );
            }
            fill_window_span(
                framebuffer,
                dirty,
                y,
                content.x.saturating_add(content.width),
                inner_x1,
                theme.window_body,
                window.opacity,
            );
        } else {
            let color = if y < content.y {
                theme.title_bar
            } else {
                theme.window_body
            };
            fill_window_span(
                framebuffer,
                dirty,
                y,
                inner_x0,
                inner_x1,
                color,
                window.opacity,
            );
        }
        y += 1;
    }
}

fn draw_window_content(framebuffer: &Framebuffer, window: Window, dirty: Rect) {
    let Some(image) = window.surface.image() else { return };
    let content = window.content_rect();
    let Some(area) = window.image_area(dirty) else { return };
    framebuffer.blit_bgra32_from_alpha(
        area.x,
        area.y,
        area.width,
        area.height,
        image.address,
        image.bytes,
        image.stride / 4,
        (area.x - content.x) as usize,
        (area.y - content.y) as usize,
        window.opacity,
    );
}

fn fill_window_span(
    framebuffer: &Framebuffer,
    dirty: Rect,
    y: i32,
    x0: i32,
    x1: i32,
    color: u32,
    opacity: u8,
) {
    let x0 = x0.max(dirty.x);
    let x1 = x1.min(dirty.x.saturating_add(dirty.width));
    if y >= dirty.y && y < dirty.y.saturating_add(dirty.height) && x0 < x1 {
        framebuffer.fill_rect_alpha(x0, y, x1 - x0, 1, color, opacity);
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_clipped_alpha(
    framebuffer: &Framebuffer,
    dirty: Rect,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: u32,
    opacity: u8,
) {
    if let Some(r) = intersect_rect(Rect::new(x, y, width, height), dirty) {
        framebuffer.fill_rect_alpha(r.x, r.y, r.width, r.height, color, opacity);
    }
}

fn fill_clipped(
    framebuffer: &Framebuffer,
    dirty: Rect,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: u32,
) {
    if let Some(r) = intersect_rect(Rect::new(x, y, width, height), dirty) {
        framebuffer.fill_rect_clip(r, color);
    }
}

fn draw_rect_clipped(
    framebuffer: &Framebuffer,
    dirty: Rect,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: u32,
) {
    fill_clipped(framebuffer, dirty, x, y, width, 1, color);
    fill_clipped(framebuffer, dirty, x, y + height - 1, width, 1, color);
    fill_clipped(framebuffer, dirty, x, y, 1, height, color);
    fill_clipped(framebuffer, dirty, x + width - 1, y, 1, height, color);
}

fn draw_drag_outline(framebuffer: &Framebuffer, dirty: Rect, rect: Rect, color: u32) {
    let mut i = 0i32;
    while i < DRAG_OUTLINE_THICKNESS {
        draw_rect_clipped(
            framebuffer,
            dirty,
            rect.x - i,
            rect.y - i,
            rect.width + i * 2,
            rect.height + i * 2,
            color,
        );
        i += 1;
    }
}

fn make_default_title(_window_id: Word) -> [u8; TITLE_TEXT_MAX] {
    let mut title = [0u8; TITLE_TEXT_MAX];
    let text = b"Window";
    let mut i = 0usize;
    while i < text.len() {
        title[i] = text[i];
        i += 1;
    }
    title
}

fn default_title_len(_window_id: Word) -> usize {
    6
}

fn decode_title_chunks(chunks: &[Word], window_id: Word) -> ([u8; TITLE_TEXT_MAX], usize) {
    let mut title = [0u8; TITLE_TEXT_MAX];
    let mut len = 0usize;
    let max = chunks.len().saturating_mul(8).min(TITLE_TEXT_MAX);
    let mut i = 0usize;
    while i < max {
        let byte = ((chunks[i / 8] >> ((i % 8) * 8)) & 0xff) as u8;
        if byte == 0 {
            break;
        }
        title[i] = sanitize_title_byte(byte);
        len += 1;
        i += 1;
    }
    if len == 0 {
        (make_default_title(window_id), default_title_len(window_id))
    } else {
        (title, len)
    }
}

fn sanitize_title_byte(byte: u8) -> u8 {
    if byte.is_ascii_graphic() || byte == b' ' {
        byte
    } else {
        b'?'
    }
}

fn parse_theme(framebuffer: &Framebuffer, data: &[u8]) -> Option<Theme> {
    const FIELD_COUNT: usize = 11;
    let mut values = [None; FIELD_COUNT];
    let mut start = 0usize;
    while start < data.len() {
        let mut end = start;
        while end < data.len() && data[end] != b'\n' {
            end += 1;
        }
        let line = trim_ascii(&data[start..end]);
        if !line.is_empty() && line[0] != b';' {
            let separator = line.iter().position(|byte| *byte == b'=')?;
            let key = trim_ascii(&line[..separator]);
            let value = trim_ascii(&line[separator + 1..]);
            let index = theme_field_index(key)?;
            values[index] = Some(parse_hex_color(value)?);
        }
        start = end.saturating_add(1);
    }

    Some(Theme {
        background_top: framebuffer_theme_color(framebuffer, values[0]?),
        background_bottom: framebuffer_theme_color(framebuffer, values[1]?),
        menu_bar: framebuffer_theme_color(framebuffer, values[2]?),
        menu_edge: framebuffer_theme_color(framebuffer, values[3]?),
        window_body: framebuffer_theme_color(framebuffer, values[4]?),
        window_frame: framebuffer_theme_color(framebuffer, values[5]?),
        title_bar: framebuffer_theme_color(framebuffer, values[6]?),
        title_text: framebuffer_theme_color(framebuffer, values[7]?),
        accent: framebuffer_theme_color(framebuffer, values[8]?),
        cursor: framebuffer_theme_color(framebuffer, values[9]?),
        cursor_shadow: framebuffer_theme_color(framebuffer, values[10]?),
    })
}

fn theme_field_index(key: &[u8]) -> Option<usize> {
    match key {
        b"background_top" => Some(0),
        b"background_bottom" => Some(1),
        b"menu_bar" => Some(2),
        b"menu_edge" => Some(3),
        b"window_body" => Some(4),
        b"window_frame" => Some(5),
        b"title_bar" => Some(6),
        b"title_text" => Some(7),
        b"accent" => Some(8),
        b"cursor" => Some(9),
        b"cursor_shadow" => Some(10),
        _ => None,
    }
}

fn trim_ascii(mut value: &[u8]) -> &[u8] {
    while value.first().is_some_and(u8::is_ascii_whitespace) {
        value = &value[1..];
    }
    while value.last().is_some_and(u8::is_ascii_whitespace) {
        value = &value[..value.len() - 1];
    }
    value
}

fn parse_hex_color(value: &[u8]) -> Option<u32> {
    if value.len() != 7 || value[0] != b'#' {
        return None;
    }
    let mut color = 0u32;
    let mut i = 1usize;
    while i < value.len() {
        color = (color << 4) | hex_digit(value[i])? as u32;
        i += 1;
    }
    Some(color)
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn framebuffer_theme_color(framebuffer: &Framebuffer, color: u32) -> u32 {
    framebuffer.color(
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
    )
}

fn clip_to_screen(rect: Rect, screen: ScreenInfo) -> Rect {
    let x0 = clamp_i32(rect.x, 0, screen.width as i32);
    let y0 = clamp_i32(rect.y, 0, screen.height as i32);
    let x1 = clamp_i32(rect.x.saturating_add(rect.width), 0, screen.width as i32);
    let y1 = clamp_i32(rect.y.saturating_add(rect.height), 0, screen.height as i32);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn intersects(a: Rect, b: Rect) -> bool {
    !intersect_rect(a, b).unwrap_or(Rect::EMPTY).is_empty()
}

#[cfg(test)]
mod present_damage_tests {
    use super::*;

    #[test]
    fn four_distant_regions_keep_three_small_present_rectangles() {
        let mut rects = [
            Rect::new(0, 0, 10, 10), Rect::new(11, 0, 10, 10),
            Rect::new(100, 0, 10, 10), Rect::new(100, 90, 10, 10),
        ];
        let count = compact_present_damage(&mut rects, 3);
        assert_eq!(count, 3);
        assert_eq!(rects[..count].iter().map(|r| r.width * r.height).sum::<i32>(), 410);
    }

    #[test]
    fn compaction_covers_every_source_pixel_for_sparse_and_legacy_present() {
        for count in 1..=64 {
            let original: alloc::vec::Vec<_> = (0..count).map(|i| {
                Rect::new((i * 37) % 110, (i * 19) % 80, 9, 7)
            }).collect();
            for limit in [1, 3] {
                let mut rects = original.clone();
                let count = compact_present_damage(&mut rects, limit);
                assert_eq!(count, rects.len().min(limit));
                for y in 0..90 {
                    for x in 0..120 {
                        let contains = |r: &Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
                        if original.iter().any(contains) {
                            assert!(rects[..count].iter().any(contains));
                        }
                    }
                }
            }
        }
    }
}

fn darken(color: u32) -> u32 {
    (color & 0xfefefe) >> 1
}

fn mix_color(a: u32, b: u32, amount: u8) -> u32 {
    let ia = 255u32.saturating_sub(amount as u32);
    let ib = amount as u32;
    let rb = (((a & 0x00ff00ff) * ia + (b & 0x00ff00ff) * ib) / 255) & 0x00ff00ff;
    let g = (((a & 0x0000ff00) * ia + (b & 0x0000ff00) * ib) / 255) & 0x0000ff00;
    rb | g
}
