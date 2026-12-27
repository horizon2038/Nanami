//! A PCI snapshot and its two inherited MMIO views. No GT reset, PTE
//! change, engine submission or display write occurs during discovery.
use super::*;
use crate::{topology::{Identity, Platform, Topology}, handoff};

pub struct Controller {
    pub identity: Identity,
    pub(super) hardware: Hardware,
    pub(super) layout: crate::pci_layout::Layout,
    pub(super) timer: Word,
    ggc: u32,
}

impl Controller {
    pub fn map(port: Word, device: Device, timer: Word, stage: &mut DisplayStage) -> Result<Self, RequestError> {
        *stage = DisplayStage::PciLayout;
        let identity = crate::topology::Identity::read(
            device.vendor_id,
            device.device_id,
            device.class,
            |offset| pci::read(port, device.address, offset, 4),
        )?;
        nanami_runtime::println!(
            "[intel-graphics] PCI device={:04x} revision={:02x} platform={:?}",
            identity.device,
            identity.revision,
            identity.platform
        );
        // probe_bar() disables decode/bus mastering and writes all ones. That
        // requires a quiesced device, not a firmware pipe still scanning out.
        let layout =
            crate::pci_layout::read(|offset, width| pci::read(port, device.address, offset, width))
                .map_err(|error| {
                    nanami_runtime::println!(
                        "[intel-graphics] inherited PCI layout unavailable: {}",
                        error
                    );
                    error
                })?;
        let ggc = pci::read(port, device.address, 0x50, 2)?;
        let size_code = (ggc >> 6) & 3;
        if ggc >= u32::from(u16::MAX) || size_code == 0 {
            nanami_runtime::println!("[intel-graphics] GGTT disabled GGC={:#x}", ggc);
            return Err(RequestError::Unsupported);
        }
        let table_bytes = (1usize << size_code) * 1024 * 1024;
        *stage = DisplayStage::Mapping;
        let (_, mmio) = nanami_runtime::request_mmio(layout.registers, MMIO_BYTES)?;
        let (_, table) = nanami_runtime::request_mmio(layout.registers + GGTT_OFFSET, table_bytes)?;
        let hardware = Hardware {
            mmio,
            table,
            entries: table_bytes / 8,
            next_page: 1,
            // GuC/firmware reserve the top of the GGTT even when PTEs happen
            // to be non-present. Never allocate there on the vacant path.
            owned: 1..(table_bytes / 8).min((1usize << 32) / PAGE_BYTES)
                - 32 * 1024 * 1024 / PAGE_BYTES,
            protected: core::array::from_fn(|_| 0..0),
        };
        Ok(Self { identity, hardware, layout, timer, ggc })
    }

    /// The mode decoder is intentionally specific to Gen9 universal planes.
    pub fn display_mode(&self) -> Result<Mode, RequestError> {
        if !matches!(self.identity.platform, Platform::Gen9(_)) {
            return Err(RequestError::Unsupported);
        }
        let hardware = &self.hardware;
        let layout = &self.layout;
        let mut mode = gen9::discover_mode(hardware, layout.aperture_bytes).map_err(|reason| {
            nanami_runtime::println!("[intel-graphics] inherited mode rejected: {} GGC={:#x} FBC={:#x} PSR={:#x} DC={:#x}",
                reason, self.ggc, hardware.read(0x43208), hardware.read(0x64800), hardware.read(0x45504));
            for pipe in 0..3 {
                let step = pipe * 0x1000;
                nanami_runtime::println!("[intel-graphics] pipe={} plane-ctl={:#x} stride={:#x} size={:#x} source={:#x}",
                    pipe, hardware.read(0x70180 + step), hardware.read(0x70188 + step),
                    hardware.read(0x70190 + step), hardware.read(0x6001c + step));
            }
            RequestError::Unsupported
        })?;
        // An enabled-looking but stopped pipe cannot complete a flip.
        let before = gen9::Vblank::read(hardware, mode);
        nanami_client::timer::timer_service_sleep_milliseconds(self.timer, 40)?;
        let after = gen9::Vblank::read(hardware, mode);
        if after.count == before.count {
            nanami_runtime::println!(
                "[intel-graphics] pipe={} frame counter stopped value={:#x}",
                mode.pipe,
                before.count
            );
            return Err(RequestError::Unsupported);
        }
        mode.refresh_millihz = after.refresh_since(&before).unwrap_or(0);
        Ok(mode)
    }
}

impl Controller {
    /// Boot path beside fb-server. No scanout or BCS is required. Plan
    /// the entire GGTT allocation before taking ownership of any engine.
    pub fn claim_render(
        mut self, port: Word, device: Device, step: &mut StartupFailure,
    ) -> Result<RenderQueue, RequestError> {
        let identity = self.identity;
        let timer = self.timer;
        let regs = &mut self.hardware;
        let aperture = self.layout.aperture_bytes;
        *step = StartupFailure::Firmware;
        let survey = firmware::survey(regs, identity.platform, aperture, || {
            nanami_client::timer::timer_service_sleep_milliseconds(timer, 40)
        })?;
        *step = StartupFailure::AddressSpace;
        let entries = regs.entries;
        regs.owned.start = regs.owned.start.max(aperture / PAGE_BYTES);
        let cursors = handoff::cursors(regs);
        regs.protected[1..].clone_from_slice(&cursors);
        let pages = crate::execlist::render::Bank::required(identity.platform) / PAGE_BYTES;
        let arena = if let Ok(start) = gen9::free_span(regs, regs.owned.end, pages) {
            regs.owned = start..start + pages;
            None
        } else {
            if !survey.aperture_only {
                nanami_runtime::println!("[intel-graphics] no vacant GGTT space outside firmware mappings");
                return Err(RequestError::Unsupported);
            }
            let range = handoff::arena(regs, entries, aperture).map_err(|_| RequestError::Unsupported)?;
            if range.len() < pages {
                return Err(RequestError::Unsupported);
            }
            let range = range.start..range.start + pages;
            Some(FirmwareArena {
                saved: range.clone().map(|index| regs.pte(index)).collect(),
                range,
            })
        };
        *step = StartupFailure::Ownership;
        handoff::retire_for_render(regs, identity.device, survey.pipes, || {
            nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
                .map_err(|_| "timer unavailable during GT takeover")
        }).map_err(|(stage, reason)| {
            *step = StartupFailure::Device(stage);
            nanami_runtime::println!("[intel-graphics] render ownership refused: {}", reason);
            RequestError::Unsupported
        })?;
        // No job can reach the hardware until the owner has installed a
        // completion route. Failure before that point can unwind the arena.
        let prepared = (|| {
            *step = StartupFailure::Topology;
            let topology = Topology::read(regs, identity.platform, identity.revision)?;
            if let Some(arena) = &arena {
                *step = StartupFailure::AddressSpace;
                arena.take(regs)?;
            }
            *step = StartupFailure::BusMaster;
            crate::pci_layout::ensure_bus_master(port, device.address, true)?;
            *step = StartupFailure::CachePolicy;
            let pat = crate::ppgtt::pat(regs, true)?;
            *step = StartupFailure::Engine;
            let queue = crate::rcs::prepare_awake(regs, entries, timer, &topology, pat, step)?;
            Ok((topology, queue))
        })();
        let (topology, queue) = prepared.map_err(|error| {
            if let Some(arena) = &arena {
                arena.restore(regs);
            }
            handoff::release(regs, identity.platform);
            error
        })?;
        nanami_runtime::println!(
            "[intel-graphics] firmware scanout preserved pipes={:#x} render GGTT={:#x}..{:#x} EUs={}",
            survey.pipes, regs.owned.start * PAGE_BYTES, regs.owned.end * PAGE_BYTES, topology.eu_count()
        );
        Ok(RenderQueue { regs: self.hardware, queue, identity, topology })
    }
}
