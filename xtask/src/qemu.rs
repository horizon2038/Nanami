use crate::{
    cli::{Arch, Gpu, Network, Nic, Platform, Run, Storage},
    rootfs, util,
};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Host {
    Mac,
    Linux,
    Other,
}
fn host() -> Host {
    if cfg!(target_os = "macos") {
        Host::Mac
    } else if cfg!(target_os = "linux") {
        Host::Linux
    } else {
        Host::Other
    }
}

pub fn validate(args: &Run) -> Result<()> {
    ensure!(
        args.common.platform()? != Platform::Rpi4b,
        "Raspberry Pi images must be booted on hardware"
    );
    if args.common.arch == Arch::Aarch64 {
        ensure!(
            args.gpu.is_none(),
            "--gpu selects the x86_64 display adapter only"
        );
        ensure!(
            args.audio.is_none() && args.audio_wav.is_none(),
            "--audio and --audio-wav require the x86_64 PCI machine"
        );
        ensure!(
            args.network() == Network::None,
            "AArch64 has no native network driver yet; use --net none"
        );
    }
    if args.network() == Network::Bridged {
        ensure!(
            args.bridge_if
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !s.contains(',')),
            "bridged networking requires --bridge-if / BRIDGE_IF"
        );
    }
    ensure!(
        matches!(args.accel.as_str(), "auto" | "none" | "tcg" | "kvm" | "hvf"),
        "unsupported accelerator (auto, none, tcg, kvm, hvf)"
    );
    ensure!(!args.sudo || cfg!(unix), "--sudo requires a Unix host");
    Ok(())
}

fn value(path: &Path) -> Result<String> {
    // QEMU's option parser treats commas as separators; doubled commas are literal.
    Ok(util::path_text(path)?.replace(',', ",,"))
}

fn accelerator(args: &Run, host: Host) -> String {
    if args.accel != "auto" {
        return args.accel.clone();
    }
    let native = args.common.arch.name() == std::env::consts::ARCH;
    match host {
        Host::Linux if native && Path::new("/dev/kvm").exists() => "kvm".into(),
        Host::Mac if native && args.common.arch == Arch::X86_64 => "hvf".into(),
        _ => "tcg".into(),
    }
}

fn network(args: &Run, host: Host, out: &mut Vec<String>) -> Result<()> {
    let netdev = match args.network() {
        Network::None => {
            out.extend(["-net".into(), "none".into()]);
            return Ok(());
        }
        Network::User => format!("user,id=net0,hostfwd={}", args.hostfwd),
        Network::Bridged => {
            let interface = args.bridge_if.as_deref().context("bridge interface")?;
            match host {
                Host::Mac => format!("vmnet-bridged,id=net0,ifname={interface}"),
                Host::Linux => format!("bridge,id=net0,br={interface}"),
                Host::Other => anyhow::bail!("bridged networking is unsupported on this host"),
            }
        }
    };
    out.extend([
        "-netdev".into(),
        netdev,
        "-device".into(),
        match args.nic {
            Nic::Virtio => "virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on",
            Nic::E1000e => "e1000e,netdev=net0,addr=5",
            Nic::Igb => "igb,netdev=net0,addr=5",
        }
        .into(),
    ]);
    if let Some(pcap) = &args.pcap {
        out.extend([
            "-object".into(),
            format!("filter-dump,id=net0-dump,netdev=net0,file={}", value(pcap)?),
        ]);
    }
    Ok(())
}

fn out_dir(root: &Path, args: &Run) -> Result<PathBuf> {
    Ok(root.join(format!(
        "spencer/out/{}-{}-{}",
        args.common.arch.name(),
        args.common.platform()?.name(),
        args.common.profile.name()
    )))
}

const HDA_OUTPUT: &str = "hda-output,audiodev=sound";

// Some QEMU codecs consume DMA on a timer and discard a full FIFO if a
// host audio callback runs late. For sample-exact WAV capture let the
// sink request data directly, where the codec supports that option.
fn configure_wav_codec(argv: &mut [String], help: &str) {
    if help
        .lines()
        .any(|line| line.trim_start().starts_with("use-timer="))
    {
        if let Some(codec) = argv.iter_mut().find(|arg| *arg == HDA_OUTPUT) {
            codec.push_str(",use-timer=off");
        }
    }
}

fn playback(args: &Run, host: Host, out: &mut Vec<String>) -> Result<()> {
    let backend = if let Some(path) = &args.audio_wav {
        format!("wav,id=sound,path={},out.frequency=48000,out.channels=2,out.format=s16", value(path)?)
    } else if let Some(backend) = &args.audio {
        let driver = match (backend.as_str(), host) {
            ("auto", Host::Mac) => "coreaudio",
            ("auto", Host::Linux) => "pa",
            ("auto", Host::Other) => "sdl",
            (driver, _) => driver,
        };
        format!("{driver},id=sound")
    } else {
        return Ok(());
    };
    out.extend([
        "-audiodev".into(), backend,
        "-device".into(), "intel-hda,addr=7".into(),
        "-device".into(), HDA_OUTPUT.into(),
    ]);
    Ok(())
}

fn boot_image(root: &Path, args: &Run) -> Result<PathBuf> {
    Ok(args
        .image
        .as_ref()
        .or(args.common.output_image.as_ref())
        .map(|p| util::absolute(root, p))
        .unwrap_or(out_dir(root, args)?.join("spencer.img")))
}

// The local KVM launcher doesn't migrate VMs. Request an invariant
// guest clock only when the running host uses TSC for timekeeping and
// exposes the corresponding flags. The guest independently checks the
// virtual frequency, cross-core ordering and the HPET reference.
fn kvm_invariant_tsc(clocksource: &str, cpuinfo: &str) -> bool {
    if clocksource.trim() != "tsc" || cpuinfo.trim().is_empty() {
        return false;
    }
    cpuinfo.trim().split("\n\n").all(|cpu| {
        let field = |name: &str| {
            cpu.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.trim() == name).then(|| value.trim())
            })
        };
        field("vendor_id") == Some("GenuineIntel")
            && field("flags").is_some_and(|flags| {
                ["tsc", "constant_tsc", "nonstop_tsc"]
                    .iter()
                    .all(|required| flags.split_whitespace().any(|f| f == *required))
            })
    })
}

fn kvm_cpu() -> &'static str {
    let source = "/sys/devices/system/clocksource/clocksource0/current_clocksource";
    if let (Ok(clock), Ok(cpu)) = (fs::read_to_string(source), fs::read_to_string("/proc/cpuinfo")) {
        if kvm_invariant_tsc(&clock, &cpu) {
            return "host,+invtsc";
        }
    }
    "host"
}

fn arguments(root: &Path, args: &Run, host: Host) -> Result<Vec<String>> {
    validate(args)?;
    let out = out_dir(root, args)?;
    let image_path = boot_image(root, args)?;
    let image = value(&image_path)?;
    let accel = accelerator(args, host);
    let cpu = args.cpu.clone().unwrap_or_else(|| {
        if accel == "kvm" && host == Host::Linux && args.common.arch == Arch::X86_64 {
            kvm_cpu().into()
        } else if matches!(accel.as_str(), "kvm" | "hvf") {
            "host".into()
        } else if args.common.arch == Arch::X86_64 {
            "max".into()
        } else {
            "cortex-a72".into()
        }
    });
    let mut result = vec![
        "-m".into(),
        args.memory.clone(),
        "-cpu".into(),
        cpu,
        "-smp".into(),
        args.smp.to_string(),
    ];
    if accel != "none" {
        result.extend([
            "-accel".into(),
            if accel == "tcg" {
                "tcg,thread=multi".into()
            } else {
                accel
            },
        ]);
    }
    if args.common.arch == Arch::X86_64 {
        match args.gpu.unwrap_or(Gpu::Virtio) {
            Gpu::Virtio => result.extend([
                "-vga".into(),
                "none".into(),
                "-device".into(),
                "virtio-vga,addr=2,xres=1920,yres=1080".into(),
            ]),
            Gpu::Std => result.extend(["-vga".into(), "std".into()]),
        }
        result.extend([
            "-machine".into(),
            format!("hpet={}", if args.no_hpet { "off" } else { "on" }),
            "-serial".into(),
            "mon:stdio".into(),
            "-drive".into(),
            format!(
                "if=pflash,format=raw,readonly=on,file={}",
                value(&root.join("spencer/a9nloader-rs/tools/OVMF_CODE.fd"))?
            ),
            "-drive".into(),
            format!(
                "if=pflash,format=raw,file={}",
                value(&out.join("OVMF_VARS.xtask.fd"))?
            ),
        ]);
        let xhci = !args.no_usb_input || args.storage == Storage::Usb;
        // The controller must precede devices whose bus is xhci.0.
        if xhci {
            // Driver Manager owns PCI interrupt configuration. QEMU 8.2
            // exposes no msi/msix switches on the qemu-xhci model.
            result.extend([
                "-fw_cfg".into(),
                "name=opt/ovmf/X-PciMmio64Mb,string=0".into(),
                "-device".into(),
                "qemu-xhci,id=xhci,addr=6".into(),
            ]);
        }
        result.extend([
            "-drive".into(),
            format!("if=none,id=nanami-disk,format=raw,file={image}"),
        ]);
        match args.storage {
            Storage::Usb => result.extend(["-device".into(), "usb-storage,id=usb-root,drive=nanami-disk,bus=xhci.0,port=3,bootindex=1".into()]),
            Storage::Ahci => result.extend(["-device".into(), "ich9-ahci,id=ahci,addr=3".into(), "-device".into(), "ide-hd,drive=nanami-disk,bus=ahci.0,bootindex=1".into()]),
            Storage::Virtio => result.extend(["-device".into(), "virtio-blk-pci,drive=nanami-disk,addr=3,bootindex=1,disable-legacy=off,disable-modern=on".into()]),
        }
        if !args.no_usb_input {
            result.extend([
                "-device".into(),
                "usb-kbd,id=usb-kbd,bus=xhci.0,port=1".into(),
                "-device".into(),
                "usb-mouse,id=usb-mouse,bus=xhci.0,port=2".into(),
            ]);
        }
        playback(args, host, &mut result)?;
        if args.headless {
            result.extend(["-display".into(), "none".into()]);
        }
    } else {
        result.extend([
            "-machine".into(),
            "virt,gic-version=2".into(),
            "-nographic".into(),
            "-bios".into(),
            value(&out.join("u-boot/u-boot.bin"))?,
            "-drive".into(),
            format!("if=none,id=boot,format=raw,file={image}"),
            "-device".into(),
            "virtio-blk-pci,drive=boot".into(),
            "-drive".into(),
            format!(
                "if=none,id=blk0,format=raw,file={}",
                value(&rootfs::path(root, &args.common))?
            ),
            "-device".into(),
            "virtio-blk-device,drive=blk0".into(),
            "-global".into(),
            "virtio-mmio.force-legacy=false".into(),
        ]);
    }
    network(args, host, &mut result)?;
    if args.snapshot {
        result.push("-snapshot".into());
    }
    if args.gdb {
        result.extend(["-s".into(), "-S".into()]);
    }
    result.extend(args.extra.iter().cloned());
    Ok(result)
}

pub fn run(root: &Path, args: &Run) -> Result<()> {
    let mut argv = arguments(root, args, host())?;
    let qemu = args
        .qemu
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("qemu-system-{}", args.common.arch.name())));
    if args.print_command {
        println!(
            "{}",
            serde_json::to_string(
                &std::iter::once(qemu.to_string_lossy().into_owned())
                    .chain(argv)
                    .collect::<Vec<_>>()
            )?
        );
        return Ok(());
    }
    let out = out_dir(root, args)?;
    if !args.common.dry_run {
        let image = boot_image(root, args)?;
        ensure!(
            image.is_file(),
            "boot image is missing; run cargo xtask build or cargo xtask run --build"
        );
        if args.common.arch == Arch::X86_64 {
            let vars = out.join("OVMF_VARS.xtask.fd");
            if !vars.exists() {
                util::write(
                    &vars,
                    &fs::read(root.join("spencer/a9nloader-rs/tools/OVMF_VARS.fd"))?,
                    false,
                )?;
            }
        } else {
            ensure!(
                out.join("u-boot/u-boot.bin").is_file()
                    && rootfs::path(root, &args.common).is_file(),
                "AArch64 U-Boot/rootfs artifacts are missing"
            );
        }
        if let Some(pcap) = &args.pcap {
            if let Some(parent) = pcap.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
        }
        if let Some(path) = &args.audio_wav {
            ensure!(
                !path.try_exists()? && !path.is_symlink() && args.pcap.as_ref() != Some(path),
                "choose a new path for the WAV recording"
            );
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            if let Ok(help) = Command::new(&qemu)
                .args(["-device", "hda-output,help"])
                .output()
            {
                if help.status.success() {
                    configure_wav_codec(&mut argv, &String::from_utf8_lossy(&help.stdout));
                }
            }
        }
    }
    let mut cmd = if args.sudo {
        let mut c = Command::new("sudo");
        c.arg(&qemu);
        c
    } else {
        Command::new(&qemu)
    };
    if host() == Host::Mac && args.network() == Network::Bridged && !args.sudo {
        eprintln!("[xtask] macOS vmnet may require --sudo or an entitled QEMU binary");
    }
    cmd.args(argv);
    util::command(cmd, args.common.dry_run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    fn parse(tail: &[&str]) -> Run {
        let cli = crate::cli::Cli::try_parse_from(
            ["xtask", "run"].into_iter().chain(tail.iter().copied()),
        )
        .unwrap();
        let crate::cli::Task::Run(args) = cli.task else {
            panic!()
        };
        args
    }
    #[test]
    fn xhci_is_created_before_usb_storage() {
        let args = arguments(Path::new("/a repo with spaces"), &parse(&[]), Host::Other).unwrap();
        let controller = args
            .iter()
            .position(|a| a.starts_with("qemu-xhci"))
            .unwrap();
        assert!(!args[controller].contains(",msi"));
        let disk = args
            .iter()
            .position(|a| a.starts_with("usb-storage"))
            .unwrap();
        assert!(controller < disk);
        assert!(args.iter().any(|a| a.contains("file=/a repo with spaces/")));
    }
    #[test]
    fn bridged_backends_match_the_host() {
        let input = parse(&["--bridge-if", "bridge0"]);
        for (h, expected) in [(Host::Mac, "vmnet-bridged"), (Host::Linux, "bridge,")] {
            assert!(arguments(Path::new("."), &input, h)
                .unwrap()
                .iter()
                .any(|s| s.starts_with(expected)));
        }
    }
    #[test]
    fn ethernet_model_is_independent_of_network_backend_and_none_has_no_nic() {
        for (nic, model) in [
            ("virtio", "virtio-net-pci,"),
            ("e1000e", "e1000e,"),
            ("igb", "igb,"),
        ] {
            let args = arguments(Path::new("."), &parse(&["--nic", nic]), Host::Other).unwrap();
            assert_eq!(
                args.iter().filter(|value| value.starts_with(model)).count(),
                1
            );
            let args = arguments(
                Path::new("."),
                &parse(&["--nic", nic, "--net", "none"]),
                Host::Other,
            )
            .unwrap();
            assert!(!args.iter().any(|value| value.starts_with(model)));
        }
    }
    #[test]
    fn playback_is_optional_output_only_and_uses_a_separate_pci_slot() {
        let root = Path::new(".");
        let plain = arguments(root, &parse(&[]), Host::Other).unwrap();
        assert!(!plain.iter().any(|s| s == "-audiodev" || s.contains("hda")));
        for (options, host, driver) in [
            (vec!["--audio"], Host::Mac, "coreaudio,id=sound"),
            (vec!["--audio"], Host::Linux, "pa,id=sound"),
            (vec!["--audio", "alsa"], Host::Linux, "alsa,id=sound"),
            (vec!["--audio", "none"], Host::Other, "none,id=sound"),
            (vec!["--audio-wav", "/x y/a,b.wav"], Host::Linux,
             "wav,id=sound,path=/x y/a,,b.wav,out.frequency=48000,out.channels=2,out.format=s16"),
        ] {
            let args = arguments(root, &parse(&options), host).unwrap();
            let offset = args.iter().position(|s| s == "-audiodev").unwrap();
            assert_eq!(&args[offset+1..offset+6], &[driver, "-device", "intel-hda,addr=7",
                "-device", "hda-output,audiodev=sound"]);
        }
        assert!(validate(&parse(&["--arch", "aarch64", "--audio"])).is_err());
        assert!(validate(&parse(&["--arch", "aarch64", "--audio-wav", "/a.wav"])).is_err());
    }
    #[test]
    fn wav_capture_only_sets_the_timer_property_if_advertised() {
        let run = parse(&["--audio-wav", "capture.wav"]);
        let mut argv = arguments(Path::new("."), &run, Host::Linux).unwrap();
        let original = argv.clone();
        configure_wav_codec(&mut argv, "hda-output options:\n  other-use-timer=<bool>\n");
        assert_eq!(argv, original);
        configure_wav_codec(&mut argv, "hda-output options:\n  use-timer=<bool> - on/off\n");
        let index = original.iter().position(|arg| arg == HDA_OUTPUT).unwrap();
        assert_eq!(argv[index], "hda-output,audiodev=sound,use-timer=off");
    }
    #[test]
    fn commas_in_image_paths_are_escaped_for_qemu() {
        assert_eq!(value(Path::new("/a,b/c.img")).unwrap(), "/a,,b/c.img");
    }

    #[test]
    fn invariant_clock_needs_active_tsc_and_complete_host_flags() {
        let good = "vendor_id\t: GenuineIntel\nflags\t: fpu tsc constant_tsc nonstop_tsc sse4_2\n";
        assert!(kvm_invariant_tsc("tsc\n", good));
        assert!(!kvm_invariant_tsc("hpet\n", good));
        assert!(!kvm_invariant_tsc("tsc", ""));
        assert!(kvm_invariant_tsc("tsc", &format!("{good}\n{good}\n")));
        let partial = format!("{good}\n{}", good.replace("nonstop_tsc", ""));
        assert!(!kvm_invariant_tsc("tsc", &partial));
        for flag in ["GenuineIntel", "constant_tsc", "nonstop_tsc", " tsc "] {
            assert!(!kvm_invariant_tsc("tsc", &good.replace(flag, " unknown ")));
        }
        let args = arguments(
            Path::new("."),
            &parse(&["--accel", "kvm", "--cpu", "host", "--net", "none"]),
            Host::Linux,
        )
        .unwrap();
        assert!(args.windows(2).any(|v| v == ["-cpu", "host"]));
    }

    #[test]
    fn validates_supported_accelerators() {
        for accelerator in ["auto", "none", "tcg", "kvm", "hvf"] {
            assert!(validate(&parse(&["--accel", accelerator])).is_ok());
        }
        assert!(validate(&parse(&["--accel", "whpx"])).is_err());
    }
    #[test]
    fn arm_uses_separate_root_disk_and_gic_v2() {
        let args = arguments(
            Path::new("."),
            &parse(&["--arch", "aarch64", "--net", "none"]),
            Host::Mac,
        )
        .unwrap();
        assert!(args.contains(&"virt,gic-version=2".into()));
        assert!(args.contains(&"virtio-blk-device,drive=blk0".into()));
        assert!(args.contains(&"tcg,thread=multi".into()));
    }

    #[test]
    fn default_virtio_display_and_explicit_framebuffer_fallback_are_mutually_exclusive() {
        for (tail, virtio) in [
            (vec![], true),
            (vec!["--gpu", "virtio"], true),
            (vec!["--gpu", "std"], false),
        ] {
            let arguments = arguments(Path::new("."), &parse(&tail), Host::Other).unwrap();
            assert_eq!(
                arguments.iter().any(|arg| arg.starts_with("virtio-vga,")),
                virtio
            );
            assert_eq!(arguments.iter().any(|arg| arg == "std"), !virtio);
        }
        assert!(validate(&parse(&["--arch", "aarch64", "--gpu", "virtio"])).is_err());
    }
}
