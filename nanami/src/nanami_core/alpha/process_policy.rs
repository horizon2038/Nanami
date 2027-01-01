//! Trusted boot-configuration policy. Image and component names have no built-in meaning.
use alloc::vec::Vec;
use nun::{CapabilityError, Word};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ProcessPolicy {
    pub priority: Option<Word>,
    pub affinity: Option<Word>,
    // Select a placement rule independently of the PCB priority.
    placement: Option<u8>,
    heap_mib: Option<u16>,
    pub platform_information: bool,
    pub service_admin: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ComponentSpec<'a> {
    pub name: &'a str,
    pub priority: Word,
    pub image_path: &'a str,
}

impl<'a> ComponentSpec<'a> {
    pub fn parse(line: &'a str) -> Result<Option<Self>, CapabilityError> {
        let mut tokens = line.split('#').next().unwrap_or("").split_whitespace();
        let Some(name) = tokens.next() else {
            return Ok(None);
        };
        if name.starts_with('@') {
            return Err(CapabilityError::InvalidArgument);
        }
        let raw_priority = tokens.next().ok_or(CapabilityError::InvalidArgument)?;
        if !raw_priority.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(CapabilityError::InvalidArgument);
        }
        let priority = raw_priority
            .parse::<Word>()
            .map_err(|_| CapabilityError::InvalidArgument)?;
        let image_path = tokens.next().ok_or(CapabilityError::InvalidArgument)?;
        if priority > 31 || tokens.next().is_some() {
            return Err(CapabilityError::InvalidArgument);
        }
        Ok(Some(Self {
            name,
            priority,
            image_path,
        }))
    }
}

impl ProcessPolicy {
    pub(super) const MAX_HEAP_MIB: Word = 2048;

    // This is only an address range. The frame directory and available
    // physical memory bound each grant independently.
    pub fn heap_limit(self, start: Word, default: Word) -> Result<Word, CapabilityError> {
        match self.heap_mib {
            Some(mib) => start
                .checked_add(Word::from(mib) << 20)
                .ok_or(CapabilityError::InvalidArgument),
            None => Ok(default),
        }
    }

    pub fn placement_class(self, priority: Word) -> Word {
        self.placement.map(Word::from).unwrap_or(priority)
    }

    pub fn priority(self, explicit: Option<Word>) -> Result<Word, CapabilityError> {
        let priority = explicit.or(self.priority).unwrap_or(4);
        if priority > 31 {
            return Err(CapabilityError::InvalidArgument);
        }
        Ok(priority)
    }
}

pub(super) struct ProcessPolicies<'a> {
    entries: Vec<(&'a str, ProcessPolicy)>,
    priority_placements: Vec<(Word, Word)>,
    local_forks: u32,
    cores: Word,
}

fn decimal_word(value: &str) -> Result<Word, CapabilityError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(CapabilityError::InvalidArgument);
    }
    value
        .parse::<Word>()
        .map_err(|_| CapabilityError::InvalidArgument)
}

fn path_key(path: &str) -> &str {
    path.strip_prefix("./")
        .unwrap_or(path)
        .trim_start_matches('/')
}

impl<'a> ProcessPolicies<'a> {
    pub fn parse(configuration: &'a str, cores: Word) -> Result<Self, CapabilityError> {
        if !(1..=64).contains(&cores) {
            return Err(CapabilityError::InvalidArgument);
        }
        let mut entries: Vec<(&'a str, ProcessPolicy)> = Vec::new();
        let mut local_forks = 0u32;
        let mut priority_placements: Vec<(Word, Word)> = Vec::new();
        for line in configuration.lines() {
            let mut tokens = line.split('#').next().unwrap_or("").split_whitespace();
            let directive = tokens.next();
            if directive == Some("@fork-local") {
                let priority = decimal_word(tokens.next().ok_or(CapabilityError::InvalidArgument)?)?;
                if priority > 31 || tokens.next().is_some()
                    || local_forks & (1 << priority) != 0
                    || priority_placements.iter().any(|(key, _)| *key == priority)
                {
                    return Err(CapabilityError::InvalidArgument);
                }
                local_forks |= 1 << priority;
                continue;
            }
            if directive == Some("@placement") {
                let priority =
                    decimal_word(tokens.next().ok_or(CapabilityError::InvalidArgument)?)?;
                let core = decimal_word(tokens.next().ok_or(CapabilityError::InvalidArgument)?)?;
                if priority > 31
                    || core >= 64
                    || local_forks & (1 << priority) != 0
                    || tokens.next().is_some()
                    || priority_placements.iter().any(|(key, _)| *key == priority)
                {
                    return Err(CapabilityError::InvalidArgument);
                }
                priority_placements.push((priority, core));
                continue;
            }
            if directive != Some("@process") {
                continue;
            }
            let image = tokens.next().ok_or(CapabilityError::InvalidArgument)?;
            if path_key(image).is_empty()
                || entries
                    .iter()
                    .any(|(name, _)| path_key(name) == path_key(image))
            {
                return Err(CapabilityError::InvalidArgument);
            }
            let mut policy = ProcessPolicy::default();
            let mut options = 0;
            let mut platform_seen = false;
            let mut services_seen = false;
            for option in tokens {
                let (key, value) = option
                    .split_once('=')
                    .ok_or(CapabilityError::InvalidArgument)?;
                let value = decimal_word(value)?;
                match key {
                    "priority" if policy.priority.is_none() && value <= 31 => {
                        policy.priority = Some(value);
                    }
                    "affinity" if policy.affinity.is_none() && value < cores => {
                        policy.affinity = Some(value);
                    }
                    "placement" if policy.placement.is_none() && value <= 31 => {
                        policy.placement = Some(value as u8);
                    }
                    "heap-mib" if policy.heap_mib.is_none()
                        && (1..=ProcessPolicy::MAX_HEAP_MIB).contains(&value) =>
                    {
                        policy.heap_mib = Some(value as u16);
                    }
                    "platform" if !platform_seen && value <= 1 => {
                        platform_seen = true;
                        policy.platform_information = value != 0;
                    }
                    "services" if !services_seen && value <= 1 => {
                        services_seen = true;
                        policy.service_admin = value != 0;
                    }
                    _ => return Err(CapabilityError::InvalidArgument),
                }
                options += 1;
            }
            if options == 0 {
                return Err(CapabilityError::InvalidArgument);
            }
            entries.push((image, policy));
        }
        Ok(Self {
            entries,
            priority_placements,
            local_forks,
            cores,
        })
    }

    pub fn local_fork(&self, priority: Word, sealed: bool, shared_vm: bool) -> bool {
        !shared_vm && self.locality_enabled(priority, sealed)
    }

    pub fn locality_enabled(&self, priority: Word, sealed: bool) -> bool {
        self.cores > 1 && sealed && priority <= 31
            && self.local_forks & (1 << priority) != 0
    }

    /// Exact per-image placement wins. A configured priority-class preference
    /// only affects scheduling, never platform/service authority or priority.
    /// Consume the automatic slot before applying a preference so other tasks
    /// keep the same round-robin sequence. An unavailable CPU leaves it intact.
    pub fn select_affinity(
        &self,
        placement_class: Word,
        requested: Option<Word>,
        automatic: impl FnOnce() -> Word,
    ) -> Word {
        if let Some(core) = requested {
            return core;
        }
        let fallback = automatic();
        self.priority_placements
            .iter()
            .find(|(key, _)| *key == placement_class)
            .map(|(_, core)| *core)
            .filter(|core| *core < self.cores)
            .unwrap_or(fallback)
    }

    /// Only configured initramfs images receive these defaults or platform access.
    /// Caller-supplied ELF buffers do not select policy with an arbitrary label.
    pub fn for_image(&self, image: &str) -> ProcessPolicy {
        self.entries
            .iter()
            .find(|(name, _)| path_key(name) == path_key(image))
            .map(|(_, policy)| *policy)
            .unwrap_or_default()
    }
}
