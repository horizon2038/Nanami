extern crate alloc;
extern crate self as nun;
pub type Word = usize;
pub use a9n_abi::CapabilityError;

#[path = "../../nanami/src/nanami_core/cpio.rs"]
mod cpio;
#[path = "../../nanami/src/nanami_core/alpha/process_policy.rs"]
mod policy;
use policy::{ComponentSpec, ProcessPolicies, ProcessPolicy};

#[test]
fn intel_graphics_short_spawn_name_preserves_resolved_archive_policy() {
    let mut archive = Vec::new();
    for (name, data) in [
        ("./bin/intel-graphics-server", b"elf".as_slice()),
        ("TRAILER!!!", b"".as_slice()),
    ] {
        archive.extend_from_slice(b"070701");
        for value in [
            1,
            0o100755,
            0,
            0,
            1,
            0,
            data.len(),
            0,
            0,
            0,
            0,
            name.len() + 1,
            0,
        ] {
            archive.extend_from_slice(format!("{value:08x}").as_bytes());
        }
        archive.extend_from_slice(name.as_bytes());
        archive.push(0);
        archive.resize((archive.len() + 3) & !3, 0);
        archive.extend_from_slice(data);
        archive.resize((archive.len() + 3) & !3, 0);
    }
    let name = "intel-graphics-server";
    assert!(name.len() <= 24);
    let entry = cpio::find_image(&archive, name).unwrap();
    assert_eq!(entry.name, "./bin/intel-graphics-server");
    let policies =
        ProcessPolicies::parse(include_str!("../../nanami/servers/boot-list"), 4).unwrap();
    assert_eq!(policies.for_image(entry.name).priority(None).unwrap(), 24);
    assert!(!policies.for_image(entry.name).platform_information);
    let limit = |image| {
        policies
            .for_image(image)
            .heap_limit(0x1000_0000, 0x7000_0000)
            .unwrap()
    };
    assert_eq!(limit(entry.name), 0x9000_0000);
    assert_eq!(limit("intel-graphics-server"), 0x7000_0000);
    assert_eq!(limit("./bin/virtio-gpu-server"), 0x7000_0000);
    assert_eq!(limit("./bin/alter-linux"), 0x7000_0000);
}

#[test]
fn heap_span_is_relative_to_the_first_free_address_and_checked() {
    let rules = ProcessPolicies::parse("@process ./bin/sample heap-mib=320", 1).unwrap();
    let policy = rules.for_image("/bin/sample");
    assert_eq!(
        policy.heap_limit(0x1800_0000, 0x7000_0000).unwrap(),
        0x2c00_0000
    );
    assert!(policy.heap_limit(usize::MAX - (320 << 20) + 1, 0).is_err());
    assert_eq!(
        ProcessPolicy::default()
            .heap_limit(0x1800_0000, 0x7000_0000)
            .unwrap(),
        0x7000_0000
    );
    assert_eq!(policy.priority(None).unwrap(), 4);
    assert!(!policy.platform_information && !policy.service_admin);
}

#[test]
fn placement_preferences_preserve_automatic_order_and_exact_affinity() {
    use core::cell::Cell;
    let policies = ProcessPolicies::parse("@placement 21 2\n@placement 22 2", 4).unwrap();
    let next = Cell::new(1usize);
    let automatic = || {
        let core = next.get();
        next.set(core + 1);
        core
    };
    assert_eq!(policies.select_affinity(21, None, automatic), 2);
    assert_eq!(next.get(), 2);
    assert_eq!(policies.select_affinity(4, None, automatic), 2);
    assert_eq!(next.get(), 3);
    assert_eq!(policies.select_affinity(22, None, automatic), 2);
    assert_eq!(next.get(), 4);
    assert_eq!(policies.select_affinity(21, Some(0), automatic), 0);
    assert_eq!(next.get(), 4);
    assert_eq!(policies.select_affinity(22, Some(3), automatic), 3);
    assert_eq!(next.get(), 4);
}

#[test]
fn unavailable_preferred_cpus_fall_back_without_hiding_invalid_exact_policy() {
    for cores in 1..=4 {
        let policies = ProcessPolicies::parse("@placement 21 2\n@placement 22 2", cores).unwrap();
        let expected = if cores > 2 { 2 } else { 0 };
        assert_eq!(policies.select_affinity(21, None, || 0), expected);
        assert_eq!(policies.select_affinity(22, None, || 0), expected);
        assert_eq!(policies.select_affinity(4, None, || cores - 1), cores - 1);
    }
    assert!(ProcessPolicies::parse("@process /image affinity=2", 1).is_err());
    assert!(ProcessPolicies::parse("@placement 21 2", 0).is_err());
    assert!(ProcessPolicies::parse("@placement 21 2", 65).is_err());
}

#[test]
fn placement_is_a_scheduling_preference_not_image_or_service_authority() {
    let policies = ProcessPolicies::parse(
        "@placement 0 0 # a numeric scheduling class\n\
         @placement 21 2\n\
         @process ./trusted priority=21 affinity=1 platform=1 services=1",
        4,
    )
    .unwrap();
    for image in [
        "rootfs-memory.elf",
        "terminal-service",
        "alter-linux",
        "unfamiliar",
    ] {
        assert_eq!(policies.for_image(image), ProcessPolicy::default());
    }
    let trusted = policies.for_image("/trusted");
    assert_eq!(trusted.priority(None).unwrap(), 21);
    assert!(trusted.platform_information);
    assert!(trusted.service_admin);
    assert_eq!(
        policies.select_affinity(21, trusted.affinity, || panic!(
            "exact affinity consumed a slot"
        )),
        1
    );
    assert_eq!(policies.select_affinity(0, None, || 3), 0);
    assert!(ComponentSpec::parse("@unknown 21 2").is_err());
}

#[test]
fn malformed_or_duplicate_placement_is_rejected_even_when_cpu_is_absent() {
    for configuration in [
        "@placement",
        "@placement 21",
        "@placement +21 2",
        "@placement -1 2",
        "@placement 32 2",
        "@placement 21 +2",
        "@placement 21 -2",
        "@placement 21 64",
        "@placement 21 999999999999999999999999",
        "@placement 21 2 extra",
        "@placement 21 platform=1",
        "@placement 21 2\n@placement 21 3",
        "@placement 021 2\n@placement 21 3",
    ] {
        assert!(
            ProcessPolicies::parse(configuration, 1).is_err(),
            "accepted {configuration}"
        );
    }
}

#[test]
fn all_priority_classes_remain_bounded_and_legacy_defaults_stay_automatic() {
    let mut configuration = String::new();
    for priority in 0..32 {
        configuration.push_str(&format!("@placement {priority} {}\n", priority % 4));
    }
    let policies = ProcessPolicies::parse(&configuration, 4).unwrap();
    let legacy = ProcessPolicies::parse("label 7 ./image\n@process ./image priority=7", 4).unwrap();
    for priority in 0..32 {
        assert_eq!(policies.select_affinity(priority, None, || 3), priority % 4);
        assert_eq!(legacy.select_affinity(priority, None, || 1), 1);
    }
    assert_eq!(policies.select_affinity(32, None, || 3), 3);
}

#[test]
fn fork_locality_is_limited_to_private_sealed_children() {
    let config = include_str!("../../nanami/servers/boot-list");
    for cores in [1, 2, 4, 64] {
        let p = ProcessPolicies::parse(config, cores).unwrap();
        assert_eq!(p.local_fork(4, true, false), cores > 1);
        assert!(!p.local_fork(4, true, true));
        assert!(!p.local_fork(4, false, false));
        assert!(!p.local_fork(5, true, false));
        assert!(!p.local_fork(32, true, false));
    }
    for bad in [
        "@fork-local", "@fork-local 32", "@fork-local 4 0", "@fork-local 4\n@fork-local 4",
        "@placement 4 0\n@fork-local 4", "@fork-local 4\n@placement 4 0",
    ] {
        assert!(ProcessPolicies::parse(bad, 4).is_err(), "{bad}");
    }
}

#[test]
fn image_placement_shares_a_preference_without_inheriting_priority_or_authority() {
    let config = "@process ./bin/provider priority=22 placement=21\n\
                  @process ./bin/pinned placement=21 affinity=0\n\
                  @placement 21 2\n@placement 22 0";
    let rules = ProcessPolicies::parse(config, 4).unwrap();
    let service = rules.for_image("/bin/provider");
    assert_eq!(service.priority(None).unwrap(), 22);
    let priority = service.priority(Some(18)).unwrap();
    assert_eq!(priority, 18);
    assert!(!service.platform_information && !service.service_admin);
    let mut calls = 0;
    let selected = rules.select_affinity(service.placement_class(priority), service.affinity, || {
        calls += 1;
        3
    });
    assert_eq!((selected, calls), (2, 1));
    let pinned = rules.for_image("bin/pinned");
    assert_eq!(rules.select_affinity(pinned.placement_class(22), pinned.affinity, || unreachable!()), 0);
    assert_eq!(rules.for_image("provider").placement_class(22), 22);
    // A missing CPU or preference must preserve the automatic slot.
    let small = ProcessPolicies::parse(config, 2).unwrap();
    assert_eq!(small.select_affinity(service.placement_class(22), None, || 1), 1);
    let missing = ProcessPolicies::parse("@process ./x placement=31\n@placement 22 0", 4).unwrap();
    assert_eq!(missing.select_affinity(missing.for_image("x").placement_class(22), None, || 3), 3);
}

#[test]
fn shipped_brokers_prefer_cpu_zero_and_honor_explicit_affinity() {
    let config = include_str!("../../nanami/servers/boot-list");
    for cores in [1, 2, 4] {
        let shipped = ProcessPolicies::parse(config, cores).unwrap();
        for priority in [21, 22] {
            let automatic = cores - 1;
            assert_eq!(shipped.select_affinity(priority, None, || automatic), 0);
            assert_eq!(
                shipped.select_affinity(priority, Some(automatic), || unreachable!()),
                automatic
            );
        }
    }
    let shipped = ProcessPolicies::parse(config, 4).unwrap();
    // The default classes for drivers, rendering and guest workers remain automatic.
    assert_eq!(shipped.select_affinity(23, None, || 3), 3);
    assert_eq!(shipped.select_affinity(24, None, || 1), 1);
    assert_eq!(shipped.select_affinity(4, None, || 1), 1);
}

#[test]
fn virtio_net_follows_the_network_service_without_moving_other_drivers() {
    let config = include_str!("../../nanami/servers/boot-list");
    let services = include_str!("../../nanami/servers/system-list");
    let network = services
        .lines()
        .find(|s| s.starts_with("network-service "))
        .unwrap();
    let priority = ComponentSpec::parse(network).unwrap().unwrap().priority;
    // Moving the service preference also moves the NIC. On smaller machines
    // the unavailable preference must preserve the automatic CPU instead.
    for (cores, expected) in [(1, 0), (2, 1), (4, 2)] {
        let moved = config.replace("@placement 22 0", "@placement 22 2");
        let rules = ProcessPolicies::parse(&moved, cores).unwrap();
        let driver = rules.for_image("./bin/virtio-net");
        assert_eq!(driver.priority(None).unwrap(), 23);
        assert_eq!(driver.affinity, None);
        assert!(!driver.platform_information && !driver.service_admin);
        assert_eq!(driver.placement_class(23), priority);
        let mut slots = 0;
        let cpu = rules.select_affinity(driver.placement_class(23), driver.affinity, || {
            slots += 1;
            cores - 1
        });
        assert_eq!((cpu, slots), (expected, 1));
        for path in [
            "./bin/intel-net",
            "./bin/ahci-server",
            "./bin/virtio-blk-server",
        ] {
            let peer = rules.for_image(path);
            assert_eq!(peer.placement_class(23), 23);
            assert_eq!(peer.affinity, None);
        }
    }
}

#[test]
fn hpet_and_hda_follow_alter_without_changing_priorities_or_periodic_fallback() {
    let boot = include_str!("../../nanami/servers/boot-list");
    let service = include_str!("../../nanami/servers/system-list")
        .lines()
        .find(|s| s.starts_with("alter-linux "))
        .unwrap();
    let class = ComponentSpec::parse(service).unwrap().unwrap().priority;
    let moved = boot.replace("@placement 21 0", "@placement 21 2");
    for (config, cores, expected) in [(boot, 4, 0), (&moved, 4, 2), (&moved, 2, 1), (&moved, 1, 0)]
    {
        let rules = ProcessPolicies::parse(config, cores).unwrap();
        for (image, priority) in [("./bin/hpet-server", 30), ("./bin/intel-hd-audio-server", 23)] {
            let driver = rules.for_image(image);
            assert_eq!(driver.priority(None).unwrap(), priority);
            assert_eq!(driver.placement_class(priority), class, "{image}");
            assert_eq!(driver.affinity, None);
            assert!(!driver.platform_information && !driver.service_admin);
            let mut slots = 0;
            let cpu = rules.select_affinity(driver.placement_class(priority), driver.affinity, || {
                slots += 1;
                cores - 1
            });
            assert_eq!((cpu, slots), (expected, 1), "{image}");
        }
        let fallback = rules.for_image("./bin/timer-server");
        assert_eq!(fallback.placement_class(30), 30);
    }
}

#[test]
fn storage_follows_the_broker_preference_without_moving_the_rtc() {
    let config = include_str!("../../nanami/servers/boot-list")
        .replace("@placement 21 0", "@placement 21 1");
    let rules = ProcessPolicies::parse(&config, 4).unwrap();
    let mut slot = 0;
    for (path, expected) in [("bin/rtc-server", 0), ("bin/ext2-server", 1)] {
        let policy = rules.for_image(path);
        let priority = policy.priority(Some(22)).unwrap();
        assert_eq!(priority, 22);
        let cpu = rules.select_affinity(policy.placement_class(priority), policy.affinity, || {
            slot += 1;
            slot
        });
        assert_eq!(cpu, expected);
    }
    assert_eq!(slot, 2);
}

#[test]
fn component_labels_do_not_carry_privileges_and_invalid_entries_are_not_ignored() {
    for label in ["arbitrary", "device-manager", "unfamiliar-endpoint"] {
        let line = format!("{label} 17 ./modules/custom");
        let entry = ComponentSpec::parse(&line).unwrap().unwrap();
        assert_eq!(
            (entry.name, entry.priority, entry.image_path),
            (label, 17, "./modules/custom")
        );
    }
    assert!(ComponentSpec::parse("  # comment").unwrap().is_none());
    for line in [
        "unknown",
        "label -1 ./image",
        "label +1 ./image",
        "label 32 ./image",
        "label 1",
        "label 1 ./image ignored-argv",
        "@typo anything",
    ] {
        assert!(ComponentSpec::parse(line).is_err(), "accepted {line}");
    }
}

#[test]
fn arbitrary_images_receive_only_explicit_defaults() {
    let policies = ProcessPolicies::parse(
        "arbitrary-label 7 ./module/foo\n@process ./module/foo priority=29 affinity=2 platform=1 # comment",
        4,
    ).unwrap();
    let foo = policies.for_image("./module/foo");
    assert_eq!(foo.priority(None).unwrap(), 29);
    assert_eq!(foo.priority(Some(17)).unwrap(), 17);
    assert_eq!(foo.affinity, Some(2));
    assert!(foo.platform_information);
    assert_eq!(policies.for_image("/module/foo"), foo);
    assert_eq!(policies.for_image("module/foo"), foo);
    for name in [
        "foo",
        "./bin/foo",
        "./module/foo.elf",
        "device-manager",
        "acpi-server",
    ] {
        assert_eq!(policies.for_image(name), ProcessPolicy::default());
    }
    assert_eq!(ProcessPolicy::default().priority(None).unwrap(), 4);
}

#[test]
fn malformed_duplicate_or_unenforceable_policy_is_rejected() {
    for line in [
        "@process",
        "@process ./image",
        "@process / priority=1",
        "@process ./image priority=32",
        "@process ./image priority=-1",
        "@process ./image priority=+1",
        "@process ./image priority=",
        "@process ./image affinity=4",
        "@process ./image placement=",
        "@process ./image placement=32",
        "@process ./image placement=+1",
        "@process ./image placement=1 placement=2",
        "@process ./image heap-mib=0",
        "@process ./image heap-mib=2049",
        "@process ./image heap-mib=-1",
        "@process ./image heap-mib=1 heap-mib=2",
        "@process ./image affinity=999999999999999999999",
        "@process ./image platform=2",
        "@process ./image platform=1 platform=0",
        "@process ./image priority=1 priority=2",
        "@process ./image affinity=1 affinity=2",
        "@process ./image unknown=1",
        "@process ./image priority=1 extra",
        "@process ./image priority=1\n@process /image affinity=0",
    ] {
        assert!(ProcessPolicies::parse(line, 4).is_err(), "accepted {line}");
    }
    assert!(ProcessPolicy::default().priority(Some(32)).is_err());
}

#[test]
fn shipped_policy_preserves_irq_dependencies_without_core_image_rules() {
    let policies =
        ProcessPolicies::parse(include_str!("../../nanami/servers/boot-list"), 1).unwrap();
    assert_eq!(policies.for_image("./bin/acpi-server").affinity, Some(0));
    assert_eq!(
        policies
            .for_image("./bin/acpi-server")
            .priority(None)
            .unwrap(),
        28
    );
    assert_eq!(
        policies
            .for_image("./bin/usb-server")
            .priority(None)
            .unwrap(),
        28
    );
    assert_eq!(
        policies
            .for_image("./bin/hpet-server")
            .priority(None)
            .unwrap(),
        30
    );
    assert_eq!(
        policies
            .for_image("./bin/ahci-server")
            .priority(None)
            .unwrap(),
        23
    );
    assert!(
        policies
            .for_image("./bin/driver-manager")
            .platform_information
    );
    assert!(
        !policies
            .for_image("./other/driver-manager")
            .platform_information
    );
    let arm =
        ProcessPolicies::parse(include_str!("../../nanami/servers/boot-list.aarch64"), 1).unwrap();
    assert_eq!(
        arm.for_image("./bin/virtio-blk-server")
            .priority(None)
            .unwrap(),
        23
    );
}
