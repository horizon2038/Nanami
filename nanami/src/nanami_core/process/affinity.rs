//! Supervised task CPU sets. Alpha is the single writer of placement state.
//! Keep a partial set across exec and choose an allowed CPU before a child
//! can run. The existing PCB operation changes only a stopped task.
use super::*;

fn choose_cpu(mut mask: Word, pid: Word) -> Word {
    // Consecutive children span the allowed CPUs even for a sparse mask.
    for _ in 0..pid % mask.count_ones() as Word {
        mask &= mask - 1;
    }
    mask.trailing_zeros() as Word
}

impl ProcessManager {
    pub(super) fn online_cpu_mask(&self) -> Word {
        // The environment supplies between one and Word::BITS CPUs.
        Word::MAX >> (Word::BITS as Word - self.online_core_count)
    }

    pub(crate) fn initialize_guest_cpus(
        &mut self,
        pid: Word,
        source: Option<&ProcessEntry>,
    ) -> Result<(), CapabilityError> {
        let set = source.map_or_else(|| self.online_cpu_mask(), |p| p.guest_cpus);
        let entry = self
            .entry_mut_by_pid(pid)
            .filter(|p| p.pid != 0 && !p.exited && !p.resource_quarantined)
            .ok_or(CapabilityError::InvalidArgument)?;
        if set != 0 && (entry.affinity >= Word::BITS as Word || set & (1 << entry.affinity) == 0) {
            return Err(CapabilityError::InvalidArgument);
        }
        entry.guest_cpus = set;
        Ok(())
    }

    pub(crate) fn constrained_child_cpu(&self, source: &ProcessEntry, pid: Word) -> Option<Word> {
        let set = source.guest_cpus;
        (set != 0 && set != self.online_cpu_mask()).then(|| choose_cpu(set, pid))
    }

    pub(crate) fn supervised_affinity(
        &mut self,
        caller: Word,
        pid: Word,
        requested: Word,
        configure: impl FnOnce(CapabilityDescriptor, Word) -> Result<(), CapabilityError>,
    ) -> Result<Word, CapabilityError> {
        let online = self.online_cpu_mask();
        let (_, task) = self.supervised_for_placement(caller, pid)?;
        if task.affinity >= Word::BITS as Word {
            return Err(CapabilityError::InvalidArgument);
        }
        let current = 1 << task.affinity;
        let allowed = if task.guest_cpus == 0 {
            current
        } else {
            online
        };
        let previous = if task.guest_cpus == 0 {
            current
        } else {
            task.guest_cpus
        };
        if requested == 0 {
            return Ok(previous);
        }
        let mask = requested & allowed;
        if mask == 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        if mask == previous {
            return Ok(previous);
        }
        if mask & current == 0 {
            let cpu = choose_cpu(mask, pid);
            configure(task.pcb, cpu)?;
            task.affinity = cpu;
        }
        // Do not retain a temporary transfer with a now invalid home CPU.
        // A rejected configure has changed neither the mask nor that home.
        use ForkPlacement::*;
        task.fork_placement = match task.fork_placement {
            Local { .. } | Burst { worker: false, .. } => Distributed,
            Burst { worker: true, .. } => Worker,
            place => place,
        };
        task.guest_cpus = mask;
        Ok(mask)
    }
}
