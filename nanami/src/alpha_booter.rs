//! The only adapter from A9N init metadata/slot layout to Alpha resource input.
//! No ordinary OS allocator, registry, service routing or child-domain manager
//! is initialized here. The shared launcher constructs a suspended Alpha.
mod capability_space;

use crate::nanami_utils::descriptor::{make_child_slot_descriptor, make_root_slot_descriptor};
use capability_space::PreparedRoot;
use nanami_uapi::alpha::{
    AlphaEnvironment, KernelVersion, MemoryResource, PlatformInformation, SelfCapabilities,
    RESOURCE_DEVICE,
};
use nun::{CapabilityError, InitInfo, InitSlotOffset};

pub fn boot(init: &InitInfo) -> ! {
    let mut environment = prepare(init)
        .unwrap_or_else(|error| crate::boot_display::fail("boot resource conversion", error));
    let archive = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/servers/initramfs.cpio"
    ));
    let mut configuration = None;
    crate::nanami_core::cpio::for_each_newc_entry(archive, |entry| {
        if entry.name == "./nanami/boot-list" {
            configuration = Some(entry.data);
        }
        Ok(())
    })
    .expect("invalid boot archive");
    crate::force_info!("[boot] Alpha Booter preparing independent Alpha");
    let prepared = crate::nanami_core::alpha_launch::prepare(
        &mut environment,
        crate::nanami_core::alpha_launch::LaunchSlots {
            root: 1310,
            root_unit: 1311,
            backing_unit: 1312,
            control: 1313,
        },
        crate::nanami_core::alpha_launch::Inputs {
            image: include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/alpha.elf")),
            archive,
            configuration: configuration.expect("missing external boot configuration"),
            retire_launcher: true,
        },
        &mut crate::nanami_core::alpha_launch::NativeWriter,
    )
    .unwrap_or_else(|error| crate::boot_display::fail("First Alpha construction", error));
    let alpha_space = make_child_slot_descriptor(
        make_root_slot_descriptor(environment.capabilities.root_radix, 1310),
        prepared.environment.capabilities.root_radix,
        InitSlotOffset::ProcessAddressSpace as usize,
    );
    crate::info!("[boot] map trace into Alpha address space");
    crate::boot_display::bootstrap::map_alpha(alpha_space)
        .unwrap_or_else(|error| crate::boot_display::fail("Alpha boot display mapping", error));
    crate::force_info!(
        "[boot] handoff ready resources={} control={:#x}",
        prepared.environment.resource_count,
        prepared.control
    );
    crate::boot_display::detach();
    nun::arch::process_control_block::resume(prepared.control).expect("First Alpha resume failed");
    nun::arch::process_control_block::suspend(environment.capabilities.process_control_block)
        .expect("Booter suspension failed");
    panic!("retired Booter resumed unexpectedly");
}

fn irq_cpu_targets(init: &InitInfo) -> [u8; nanami_uapi::device::IRQ_CPU_COUNT_MAX] {
    let mut targets = [u8::MAX; nanami_uapi::device::IRQ_CPU_COUNT_MAX];
    #[cfg(target_arch = "x86_64")]
    {
        const CPU_TARGET_COUNT: usize = 16;
        const CPU_TARGET_FIRST: usize = CPU_TARGET_COUNT + 1;
        if init.arch_info[CPU_TARGET_COUNT] == init.core_count && init.core_count <= targets.len() {
            for (cpu, target) in targets[..init.core_count].iter_mut().enumerate() {
                *target = u8::try_from(init.arch_info[CPU_TARGET_FIRST + cpu]).unwrap_or(u8::MAX);
            }
        }
    }
    targets
}

pub fn prepare(init: &InitInfo) -> Result<AlphaEnvironment, CapabilityError> {
    let root = PreparedRoot::bootstrap(init)?;
    let descriptor =
        |slot: InitSlotOffset| make_root_slot_descriptor(root.root_radix, slot as usize);
    let mut environment = AlphaEnvironment {
        capabilities: SelfCapabilities {
            capability_space: root.root_descriptor,
            root_radix: root.root_radix,
            address_space: descriptor(InitSlotOffset::ProcessAddressSpace),
            process_control_block: descriptor(InitSlotOffset::ProcessControlBlock),
            page_tables: descriptor(InitSlotOffset::ProcessPageTableNode),
            frames: descriptor(InitSlotOffset::ProcessFrameNode),
            ipc_buffer: descriptor(InitSlotOffset::ProcessIpcBufferFrame),
            interrupt_region: descriptor(InitSlotOffset::InterruptRegion),
            io_ports: descriptor(InitSlotOffset::IoPort),
        },
        platform: PlatformInformation {
            architecture: init.architecture_name,
            platform: init.platform_name,
            core_count: init.core_count,
            rsdp_address: init.arch_info[0],
            kernel: KernelVersion {
                major: init.kernel_major_version,
                minor: init.kernel_minor_version,
                patch: init.kernel_patch_version,
                pre_release: init.kernel_pre_release,
                build_metadata: init.kernel_build_metadata,
            },
            irq_cpu_targets: irq_cpu_targets(init),
        },
        framebuffer: crate::boot_display::bootstrap::framebuffer(init).unwrap_or_default(),
        resource_count: init.generic_list_count,
        bootstrap_resource: root.bootstrap_generic_index,
        ..AlphaEnvironment::default()
    };
    let generics = descriptor(InitSlotOffset::GenericNode);
    for (index, generic) in init.generic_list[..init.generic_list_count]
        .iter()
        .enumerate()
    {
        let flags = if generic.is_device {
            RESOURCE_DEVICE
        } else {
            0
        };
        let consumed_bytes = if index == root.root_generic_index {
            root.root_generic_consumed_bytes
        } else {
            crate::boot_display::bootstrap::consumed(index)
        };
        environment.resources[index] = MemoryResource {
            capability: make_child_slot_descriptor(generics, 7, index),
            address: generic.address,
            size_radix: generic.size_radix as usize,
            flags,
            consumed_bytes,
        };
    }
    environment
        .validate()
        .map_err(|_| CapabilityError::InvalidArgument)?;
    Ok(environment)
}
