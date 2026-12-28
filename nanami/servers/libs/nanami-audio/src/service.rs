//! One playback stream, with a staging window for the active native peer.
//! The device supplies its own polling interval or sends notifications.
use crate::PlaybackDevice;
use nanami_client::{audio, registry, timer};
use nanami_runtime::{
    ipc::{self, ServiceEvent, ServiceRequest},
    RequestError, Word, OS_RESPONSE_FATAL, OS_RESPONSE_INVALID_ARGUMENT, OS_RESPONSE_OK,
    OS_RESPONSE_PERMISSION_DENIED, PROCESS_SLOT_NOTIFICATION,
};

struct Owner {
    pid: Word,
    handle: Word,
    local: Word,
    format: audio::Format,
}
struct Service<D> {
    stream: D,
    owner: Option<Owner>,
    generation: Word,
}

impl<D: PlaybackDevice> Service<D> {
    fn release(&mut self) -> Result<(), RequestError> {
        self.stream.stop()?;
        if let Some(owner) = self.owner.take() {
            nanami_runtime::request_mapping_release(owner.local, audio::WINDOW_BYTES)?;
        }
        Ok(())
    }

    fn open(&mut self, pid: Word, spec: Word) -> Result<(Word, Word), RequestError> {
        let format = audio::Format::decode(spec).ok_or(RequestError::InvalidArgument)?;
        if !self.stream.profiles().iter().any(|p| p.format == format) {
            return Err(RequestError::InvalidArgument);
        }
        if let Some(owner) = &self.owner {
            if owner.pid == pid || nanami_runtime::request_process_alive(owner.pid)? {
                return Err(RequestError::Status(audio::BUSY));
            }
            self.release()?;
        }
        let (local, peer) = nanami_runtime::request_shared_memory(pid, audio::WINDOW_BYTES)?;
        if local == 0
            || peer == 0
            || (local | peer) & 4095 != 0
            || local.checked_add(audio::WINDOW_BYTES).is_none()
        {
            return Err(RequestError::Protocol);
        }
        self.generation = self.generation.wrapping_add(1).max(1);
        self.owner = Some(Owner {
            pid,
            handle: self.generation,
            local,
            format,
        });
        Ok((self.generation, peer))
    }

    fn handle(&mut self, r: ServiceRequest) -> Result<(Word, Word), RequestError> {
        if r.identifier == 0 {
            return Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED));
        }
        match r.code {
            audio::INFO => return Ok((audio::VERSION, self.stream.profiles().len())),
            audio::PROFILE => {
                let profile = self
                    .stream
                    .profiles()
                    .get(r.arg0)
                    .ok_or(RequestError::InvalidArgument)?;
                return Ok((profile.format.encode(), profile.capacity));
            }
            audio::OPEN => return self.open(r.identifier, r.arg0),
            _ => {}
        }
        let owner = self
            .owner
            .as_ref()
            .filter(|o| o.pid == r.identifier && o.handle == r.arg0)
            .ok_or(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))?;
        match r.code {
            audio::PREPARE => self.stream.prepare(owner.format)?,
            audio::START => self.stream.start()?,
            audio::WRITE => {
                if r.arg1 > audio::WINDOW_BYTES / owner.format.frame_bytes() {
                    return Err(RequestError::InvalidArgument);
                }
                let accepted = unsafe { self.stream.write(owner.local, r.arg1)? };
                if accepted > r.arg1 {
                    return Err(RequestError::Protocol);
                }
                return Ok((accepted, self.stream.status().0));
            }
            audio::DRAIN => self.stream.drain()?,
            audio::POSITION => return Ok(self.stream.status()),
            audio::STOP => self.stream.stop()?,
            audio::CLOSE => self.release()?,
            _ => return Err(RequestError::InvalidArgument),
        }
        Ok((0, 0))
    }
}

pub fn serve(timer_port: Word, stream: impl PlaybackDevice) -> Result<(), RequestError> {
    let profiles = stream.profiles();
    if profiles.is_empty()
        || profiles
            .iter()
            .any(|p| p.capacity == 0 || audio::Format::decode(p.format.encode()) != Some(p.format))
    {
        return Err(RequestError::InvalidArgument);
    }
    let notify = PROCESS_SLOT_NOTIFICATION;
    ipc::bind_current_thread_notification(ipc::process_slot_descriptor(notify))?;
    let port = ipc::process_slot_descriptor(nanami_client::uapi::registry::SERVICE_PORT_SLOT);
    let mut service = Service {
        stream,
        owner: None,
        generation: 0,
    };
    let mut armed = false;
    let mut failed = false;
    let mut reply = None;
    registry::register_service(audio::SERVICE)?;
    nanami_runtime::println!(
        "[audio-service] playback ready profiles={}",
        service.stream.profiles().len()
    );
    loop {
        let event = match reply.take() {
            Some((status, a, b)) => ipc::service_reply_receive_event(port, status, a, b)?,
            None => ipc::service_receive_event(port)?,
        };
        if failed {
            if matches!(event, ServiceEvent::Request(_)) {
                reply = Some((OS_RESPONSE_FATAL, 0, 0));
            }
            continue;
        }
        let result = (|| -> Result<(), RequestError> {
            let badge = match event {
                ServiceEvent::Notification { identifier, .. } => identifier,
                _ => 0,
            };
            service.stream.advance(badge)?;
            match event {
                ServiceEvent::Request(request) => {
                    reply = Some(match service.handle(request) {
                        Ok((a, b)) => (OS_RESPONSE_OK, a, b),
                        Err(RequestError::InvalidArgument) => (OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
                        Err(RequestError::Status(status)) => (status, 0, 0),
                        Err(e) => return Err(e),
                    });
                }
                ServiceEvent::Notification { identifier, .. } => {
                    if identifier & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
                        armed = false;
                    }
                }
                ServiceEvent::Fault { .. } => {}
            }
            if let Some(delay) = service.stream.poll_interval_ms().filter(|_| !armed) {
                timer::timer_service_sleep_async_on_notification_milliseconds(
                    timer_port,
                    delay.max(1),
                    notify,
                )?;
                armed = true;
            }
            Ok(())
        })();
        if let Err(error) = result {
            // Never leave a caller indefinitely waiting for a broken controller.
            let _ = service.release();
            failed = true;
            if matches!(event, ServiceEvent::Request(_)) {
                reply = Some((OS_RESPONSE_FATAL, 0, 0));
            }
            nanami_runtime::println!("[audio-service] playback disabled: {}", error);
        }
    }
}
