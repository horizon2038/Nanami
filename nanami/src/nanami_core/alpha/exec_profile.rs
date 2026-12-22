//! Opt-in local counter samples for fork, exec and reap diagnosis.
//! Alpha stays on one core; elapsed ticks include interrupts/descheduling.
const ENABLED: bool = match option_env!("NANAMI_EXEC_PROFILE") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => false,
};

pub(super) fn stamp() -> u64 {
    if !ENABLED {
        return 0;
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let low: u32;
        let high: u32;
        core::arch::asm!("lfence", "rdtsc", "lfence", out("eax") low, out("edx") high,
            options(nostack, preserves_flags));
        (u64::from(high) << 32) | u64::from(low)
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let ticks: u64;
        core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) ticks,
            options(nostack, preserves_flags));
        ticks
    }
}

/// The run timers partition the publication loop. Device pages and run
/// discovery are charged to the remainder. No output inside a timed run.
#[derive(Default)]
pub(super) struct Fork {
    entry: u64,
    planned: u64,
    collected: u64,
    checked: u64,
    share: u64,
    copy: u64,
}

impl Fork {
    pub(super) fn start() -> Self {
        Self { entry: stamp(), ..Self::default() }
    }

    pub(super) fn planned(&mut self) { self.planned = stamp(); }
    pub(super) fn collected(&mut self) { self.collected = stamp(); }
    pub(super) fn checked(&mut self) { self.checked = stamp(); }

    pub(super) fn account(&mut self, start: u64, shared: bool) {
        if ENABLED {
            let ticks = stamp().saturating_sub(start);
            if shared { self.share += ticks; } else { self.copy += ticks; }
        }
    }

    pub(super) fn report(self, pid: usize, pages: usize, aliases: usize, devices: usize, deferred: usize) {
        if !ENABLED { return; }
        let rest = stamp().saturating_sub(self.checked)
            .saturating_sub(self.share).saturating_sub(self.copy);
        crate::force_info!(
            "[fork.profile] pid={} pages={} plan={} collect={} check={} share={} copy={} rest={} aliases={} devices={} deferred={} counter-ticks=true",
            pid, pages, self.planned.saturating_sub(self.entry),
            self.collected.saturating_sub(self.planned), self.checked.saturating_sub(self.collected),
            self.share, self.copy, rest, aliases, devices, deferred
        );
    }
}

/// Non-overlapping subintervals of the image phase. Keep all output
/// after the last sample, including on the large private-page path.
#[derive(Default)]
pub(super) struct Image {
    entry: u64,
    admitted: u64,
    staged: u64,
    fills: usize,
    copied: usize,
    aliases: usize,
    runs: usize,
    private: usize,
    alias_ticks: u64,
    private_ticks: u64,
}

impl Image {
    pub(super) fn admitted(entry: u64) -> Self {
        Self { entry, admitted: stamp(), ..Self::default() }
    }

    pub(super) fn refill(&mut self, bytes: usize) {
        if ENABLED {
            self.fills += 1;
            self.copied += bytes;
        }
    }

    pub(super) fn parsed(&mut self) {
        self.staged = stamp();
    }

    pub(super) fn alias_range(&mut self, pages: usize, start: u64) {
        if ENABLED {
            self.alias_ticks += stamp().saturating_sub(start);
            self.aliases += pages;
            self.runs += 1;
        }
    }

    pub(super) fn private_page(&mut self, start: u64) {
        if ENABLED {
            self.private_ticks += stamp().saturating_sub(start);
            self.private += 1;
        }
    }
}

pub(super) fn report(pid: usize, image_pages: usize, stamps: [u64; 6], detail: Image) {
    if !ENABLED {
        return;
    }
    let ticks = core::array::from_fn::<_, 5, _>(|i| stamps[i + 1].saturating_sub(stamps[i]));
    crate::force_info!(
        "[exec.profile] pid={} image-pages={} unmap={} space={} plan={} image={} stack={} aliases={} runs={} private={} alias-ticks={} private-ticks={} admission={} stage={} prepare={} window-fills={} window-bytes={} counter-ticks=true",
        pid, image_pages, ticks[0], ticks[1], ticks[2], ticks[3], ticks[4],
        detail.aliases, detail.runs, detail.private, detail.alias_ticks, detail.private_ticks,
        detail.admitted.saturating_sub(detail.entry), detail.staged.saturating_sub(detail.admitted),
        stamps[0].saturating_sub(detail.staged), detail.fills, detail.copied
    );
}

pub(super) fn report_reap(pid: usize, references: usize, stamps: [u64; 10]) {
    if !ENABLED {
        return;
    }
    let ticks = core::array::from_fn::<_, 9, _>(|i| stamps[i + 1].saturating_sub(stamps[i]));
    crate::force_info!(
        "[reap.profile] pid={} refs={} invalidate={} revoke={} remove={} tables={} ram={} deferred={} references={} arena={} entry={} counter-ticks=true",
        pid, references, ticks[0], ticks[1], ticks[2], ticks[3], ticks[4], ticks[5], ticks[6], ticks[7], ticks[8]
    );
}

pub(super) fn report_drop(pid: usize, references: usize, reset: u64, phases: [u64; 4]) {
    if !ENABLED {
        return;
    }
    crate::force_info!(
        "[exec.drop.profile] pid={} refs={} reset={} unmap={} remove={} ram={} deferred={} counter-ticks=true",
        pid, references, reset, phases[0], phases[1], phases[2], phases[3]
    );
}
