//! Control channel for shared graphics allocations and timeline objects.
//! These calls do not submit drawing commands or select a Vulkan device.
use super::{request, resource::*, RequestError, Word};
use core::sync::atomic::{fence, Ordering};

#[derive(Debug)]
pub struct Session {
    port: Word,
    id: Word,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub source: Word,
    pub token: Word,
}

#[derive(Debug)]
pub struct Mapping {
    session: Word,
    token: Word,
    address: Word,
    bytes: Word,
}

impl Mapping {
    pub fn address(&self) -> Word {
        self.address
    }
    pub fn bytes(&self) -> Word {
        self.bytes
    }
}

pub fn features(port: Word) -> Result<Word, RequestError> {
    let (version, bits) = request(port, GET_PROTOCOL_INFO, [VERSION, 0, 0, 0], 2)?;
    if version != VERSION {
        return Err(RequestError::Protocol);
    }
    Ok(bits)
}

impl Session {
    pub fn open(port: Word) -> Result<Self, RequestError> {
        let (id, capacity) = request(port, OPEN_SESSION, [VERSION, 0, 0, 0], 2)?;
        if id == 0 || capacity == 0 {
            return Err(RequestError::Protocol);
        }
        Ok(Self { port, id })
    }

    pub fn id(&self) -> Word {
        self.id
    }

    fn call(
        &self,
        code: Word,
        a: Word,
        b: Word,
        c: Word,
        words: u8,
    ) -> Result<(Word, Word), RequestError> {
        if self.id == 0 {
            return Err(RequestError::InvalidArgument);
        }
        request(self.port, code, [self.id, a, b, c], words)
    }

    pub fn close(&mut self) -> Result<(), RequestError> {
        self.call(CLOSE_SESSION, 0, 0, 0, 2)?;
        self.id = 0;
        Ok(())
    }

    pub fn buffer(&self, bytes: Word, rights: Word) -> Result<(Word, Word), RequestError> {
        let size = allocation_size(bytes).ok_or(RequestError::InvalidArgument)?;
        let (handle, actual) = self.call(CREATE_RESOURCE, bytes, rights, 0, 4)?;
        if handle == 0 || actual != size {
            return Err(RequestError::Protocol);
        }
        Ok((handle, actual))
    }

    /// Allocate fresh, unshareable command and reply storage. Send the
    /// session id to the peer using the application's control channel.
    /// Release the handle to withdraw an outstanding offer.
    pub fn create_channel(
        &self,
        peer_pid: Word,
        descriptor: super::channel::Descriptor,
    ) -> Result<(Word, Word), RequestError> {
        let word = descriptor.encode().ok_or(RequestError::InvalidArgument)?;
        self.call(CREATE_CHANNEL, peer_pid, word, 0, 4)
    }

    /// Require a one-use offer from the specified owner and source session
    /// matching the complete layout. Both peers release their own handles.
    pub fn accept_channel(
        &self,
        source: Word,
        owner_pid: Word,
        descriptor: super::channel::Descriptor,
    ) -> Result<(Word, Word), RequestError> {
        let word = descriptor.encode().ok_or(RequestError::InvalidArgument)?;
        self.call(ACCEPT_CHANNEL, source, owner_pid, word, 5)
    }

    pub fn image(&self, buffer: Word, descriptor: ImageDescriptor) -> Result<Word, RequestError> {
        let (a, b) = descriptor.words().ok_or(RequestError::InvalidArgument)?;
        self.call(CREATE_IMAGE, buffer, a, b, 5).map(|r| r.0)
    }

    /// Opt in to sharing the complete page-rounded allocation with a
    /// compositor. Ordinary image views remain unmappable.
    pub fn packed_image(
        &self,
        buffer: Word,
        descriptor: ImageDescriptor,
    ) -> Result<Word, RequestError> {
        let (a, b) = descriptor.words().ok_or(RequestError::InvalidArgument)?;
        self.call(CREATE_PACKED_IMAGE, buffer, a, b, 5).map(|r| r.0)
    }

    /// Grant access to a complete dedicated image including row padding
    /// and the final page tail. The caller must own all of these bytes.
    pub fn mapped_image(
        &self,
        buffer: Word,
        descriptor: ImageDescriptor,
    ) -> Result<Word, RequestError> {
        let (a, b) = descriptor.words().ok_or(RequestError::InvalidArgument)?;
        self.call(CREATE_MAPPED_IMAGE, buffer, a, b, 5).map(|r| r.0)
    }

    pub fn query(&self, handle: Word) -> Result<(Word, Word), RequestError> {
        self.call(QUERY_RESOURCE, handle, 0, 0, 3)
    }

    pub fn layout(&self, handle: Word) -> Result<ImageDescriptor, RequestError> {
        let (a, b) = self.call(QUERY_RESOURCE, handle, 1, 0, 4)?;
        ImageDescriptor::decode(a, b, super::MAX_BUFFER_BYTES).ok_or(RequestError::Protocol)
    }

    pub fn size(&self, buffer: Word) -> Result<Word, RequestError> {
        let (n, reserved) = self.call(QUERY_RESOURCE, buffer, 1, 0, 4)?;
        if reserved != 0 || allocation_size(n) != Some(n) {
            return Err(RequestError::Protocol);
        }
        Ok(n)
    }

    pub fn release(&self, handle: Word) -> Result<(), RequestError> {
        self.call(RELEASE_RESOURCE, handle, 0, 0, 3).map(|_| ())
    }

    pub fn export(
        &self,
        handle: Word,
        target: Word,
        rights: Word,
    ) -> Result<Transfer, RequestError> {
        let (token, _) = self.call(EXPORT_RESOURCE, handle, target, rights, 5)?;
        Ok(Transfer {
            source: self.id,
            token,
        })
    }

    pub fn import(&self, transfer: Transfer) -> Result<(Word, Word), RequestError> {
        self.call(IMPORT_RESOURCE, transfer.source, transfer.token, 0, 4)
    }

    /// Authenticate the transfer source against the sender of an
    /// independent window request before consuming the one-use offer.
    pub fn import_from(
        &self,
        transfer: Transfer,
        owner: Word,
    ) -> Result<(Word, Word), RequestError> {
        self.call(IMPORT_FROM, transfer.source, transfer.token, owner, 5)
    }

    pub fn map(&self, buffer: Word, bytes: Word) -> Result<Mapping, RequestError> {
        if allocation_size(bytes) != Some(bytes) {
            return Err(RequestError::InvalidArgument);
        }
        let (token, address) = self.call(MAP_RESOURCE, buffer, bytes, 0, 4)?;
        if token == 0 || address == 0 || address & 4095 != 0 || address.checked_add(bytes).is_none()
        {
            return Err(RequestError::Protocol);
        }
        fence(Ordering::Acquire);
        Ok(Mapping {
            session: self.id,
            token,
            address,
            bytes,
        })
    }

    /// First release the caller's Alpha mapping. If the acknowledgement
    /// fails, a retry skips that step so it cannot release a reused address.
    pub fn unmap(&self, mapping: &mut Mapping) -> Result<(), RequestError> {
        if mapping.session != self.id || mapping.token == 0 || self.id == 0 {
            return Err(RequestError::InvalidArgument);
        }
        if mapping.address != 0 {
            fence(Ordering::Release);
            nanami_runtime::request_mapping_release(mapping.address, mapping.bytes)?;
            mapping.address = 0;
        }
        self.call(UNMAP_RESOURCE, mapping.token, 0, 0, 3)?;
        mapping.token = 0;
        Ok(())
    }

    pub fn timeline(&self, initial: Word, rights: Word) -> Result<Word, RequestError> {
        self.call(CREATE_SYNC, initial, rights, 0, 4).map(|r| r.0)
    }

    pub fn signal(&self, handle: Word, value: Word) -> Result<(), RequestError> {
        fence(Ordering::Release);
        self.call(SIGNAL_SYNC, handle, value, 0, 4).map(|_| ())
    }

    pub fn value(&self, handle: Word) -> Result<Word, RequestError> {
        let (value, _) = self.call(QUERY_SYNC, handle, 0, 0, 3)?;
        fence(Ordering::Acquire);
        Ok(value)
    }

    /// Atomically test and arm a one-shot notification. A false result
    /// reserves the session's wait slot until signal, cancellation or release.
    pub fn arm(&self, handle: Word, value: Word, slot: Word) -> Result<bool, RequestError> {
        let (current, ready) = self.call(WAIT_SYNC, handle, value, slot, 5)?;
        if ready != (current >= value) as Word {
            return Err(RequestError::Protocol);
        }
        fence(Ordering::Acquire);
        Ok(ready != 0)
    }

    pub fn cancel(&self, handle: Word, slot: Word) -> Result<(), RequestError> {
        self.call(CANCEL_WAIT, handle, slot, 0, 4).map(|_| ())
    }
}
