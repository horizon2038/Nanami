use nanami_runtime::Word;

pub fn retain_queued_input_wake(
    queue: &nanami_client::input::InputEventQueue,
    processed: usize,
) -> bool {
    let backlogged = processed == crate::constants::MAX_INPUT_EVENTS_PER_FRAME && !queue.is_empty();
    if backlogged {
        // Badges coalesce. Preserve the consumed hint until all queued work
        // has been drained, rather than waiting for another producer event.
        nanami_runtime::ipc::preserve_interrupted_notification(
            nanami_client::gfx::honoka::HONOKA_NOTIFICATION_INPUT,
        );
    }
    backlogged
}

#[derive(Clone, Copy)]
pub enum InputEvent {
    Key { code: Word, pressed: bool },
    MouseMove { dx: i32, dy: i32 },
    MouseButton { code: Word, pressed: bool },
    MouseWheel { delta: i32 },
    Unknown,
}

pub fn decode_input_event(packed: Word) -> InputEvent {
    let (kind, code, value0, value1, _) = nanami_client::input::unpack_input_event(packed);
    match kind {
        nanami_client::input::INPUT_EVENT_KIND_KEY => InputEvent::Key {
            code,
            pressed: value0 != 0,
        },
        nanami_client::input::INPUT_EVENT_KIND_MOUSE_MOVE => InputEvent::MouseMove {
            dx: value0 as i32,
            dy: value1 as i32,
        },
        nanami_client::input::INPUT_EVENT_KIND_MOUSE_BUTTON => InputEvent::MouseButton {
            code,
            pressed: value0 != 0,
        },
        nanami_client::input::INPUT_EVENT_KIND_MOUSE_WHEEL => InputEvent::MouseWheel {
            delta: value0 as i32,
        },
        _ => InputEvent::Unknown,
    }
}
