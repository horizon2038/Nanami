use super::*;

pub struct Allocation {
    _storage: Vec<u8>,
    pub address: Word,
    pub bytes: Word,
    pub owned: bool,
}

pub struct Effects {
    pub allocations: Vec<Allocation>,
    pub shares: Vec<(Word, Word, Word)>,
    pub releases: Vec<(Word, Word)>,
    pub liveness: Vec<Word>,
    pub alive: Result<bool, RequestError>,
    pub alive_by_pid: std::collections::BTreeMap<Word, Result<bool, RequestError>>,
    pub create_error: Option<RequestError>,
    pub share_error: Option<RequestError>,
    pub share_reply: Option<Word>,
    pub release_error: Option<RequestError>,
    pub wire_calls: Vec<(Word, Word, [Word; 4], Word)>,
    pub wire_reply: Result<(Word, Word, Word), RequestError>,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            allocations: Vec::new(),
            shares: Vec::new(),
            releases: Vec::new(),
            liveness: Vec::new(),
            alive: Ok(true),
            alive_by_pid: Default::default(),
            create_error: None,
            share_error: None,
            share_reply: None,
            release_error: None,
            wire_calls: Vec::new(),
            wire_reply: Ok((OS_RESPONSE_OK, 0, 0)),
        }
    }
}

thread_local! { pub static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }

pub fn reset() {
    EFFECTS.with_borrow_mut(|effects| *effects = Effects::default());
}

pub fn request_memory_create(bytes: Word) -> Result<Word, RequestError> {
    EFFECTS.with_borrow_mut(|effects| {
        if let Some(error) = effects.create_error {
            return Err(error);
        }
        let storage = vec![0u8; bytes + 4095];
        let address = (storage.as_ptr() as Word + 4095) & !4095;
        effects.allocations.push(Allocation {
            _storage: storage,
            address,
            bytes,
            owned: true,
        });
        Ok(address)
    })
}

pub fn request_mapping_share(peer: Word, local: Word, bytes: Word) -> Result<Word, RequestError> {
    EFFECTS.with_borrow_mut(|effects| {
        assert!(effects.allocations.iter().any(|allocation| allocation.owned
            && allocation.address == local
            && allocation.bytes == bytes));
        effects.shares.push((peer, local, bytes));
        if let Some(error) = effects.share_error {
            return Err(error);
        }
        Ok(effects.share_reply.unwrap_or(local))
    })
}

pub fn request_mapping_release(local: Word, bytes: Word) -> Result<(), RequestError> {
    EFFECTS.with_borrow_mut(|effects| {
        let allocation = effects
            .allocations
            .iter_mut()
            .find(|allocation| allocation.address == local && allocation.bytes == bytes)
            .unwrap();
        assert!(
            allocation.owned,
            "uncertain native release must never be retried"
        );
        allocation.owned = false;
        effects.releases.push((local, bytes));
        // Keep peer views alive as native page references do. A lost response
        // can follow a completed native release; poison/retry tests cover it.
        effects.release_error.map_or(Ok(()), Err)
    })
}

pub fn request_process_alive(pid: Word) -> Result<bool, RequestError> {
    EFFECTS.with_borrow_mut(|effects| {
        effects.liveness.push(pid);
        effects
            .alive_by_pid
            .get(&pid)
            .copied()
            .unwrap_or(effects.alive)
    })
}

pub fn wire(
    port: Word,
    code: Word,
    args: [Word; 4],
    words: Word,
) -> Result<(Word, Word, Word), RequestError> {
    EFFECTS.with_borrow_mut(|effects| {
        effects.wire_calls.push((port, code, args, words));
        effects.wire_reply
    })
}
