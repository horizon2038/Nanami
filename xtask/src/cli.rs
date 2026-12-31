use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Build and boot Nanami without host shell scripts")]
pub struct Cli {
    #[command(subcommand)]
    pub task: Task,
}

#[derive(Subcommand)]
pub enum Task {
    /// Build user space, initramfs, rootfs, A9N and the boot disk.
    #[command(alias = "image")]
    Build(Common),
    /// Build all native services/apps and the boot initramfs.
    Servers(Common),
    /// Build selected rootfs applications and package them without building the boot stack.
    Apps(Common),
    /// Package previously built applications into a Rust-generated ext2 image.
    Rootfs(Common),
    /// Boot the existing image (add --build to build first).
    Run(Run),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Arch {
    #[value(alias = "x86_64")]
    X86_64,
    Aarch64,
}
impl Arch {
    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Platform {
    Pc99,
    Qemu,
    Rpi4b,
}
impl Platform {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pc99 => "pc99",
            Self::Qemu => "qemu",
            Self::Rpi4b => "rpi4b",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Profile {
    Release,
    Debug,
}
impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Debug => "debug",
        }
    }
}

#[derive(Clone, Debug, Args)]
pub struct Common {
    #[arg(long, value_enum, default_value = "x86-64")]
    pub arch: Arch,
    #[arg(long, value_enum)]
    pub platform: Option<Platform>,
    #[arg(long, value_enum, default_value = "release")]
    pub profile: Profile,
    /// Rootfs staging image; defaults to out/ext2[-aarch64].img.
    #[arg(long)]
    pub rootfs: Option<PathBuf>,
    /// Boot disk output (build/run); defaults to spencer/out/<target>/spencer.img.
    #[arg(long)]
    pub output_image: Option<PathBuf>,
    #[arg(long, default_value = "64", value_parser = clap::value_parser!(u32).range(1..))]
    pub size_mib: u32,
    /// ext2 block size; 4096 permits larger Linux userspace libraries.
    #[arg(long, default_value_t = 1024)]
    pub rootfs_block_size: usize,
    /// Replace an existing rootfs explicitly. Guest data will be lost.
    #[arg(long)]
    pub rebuild_rootfs: bool,
    /// Tree for /alter/linux/opt/nanami (default: shared-linux/).
    #[arg(long, visible_alias = "shared-linux-dir", env = "LINUX_BIN_DIR")]
    pub linux_bin_dir: Option<PathBuf>,
    /// Omit the shared Linux tree.
    #[arg(
        long,
        visible_alias = "no-shared-linux",
        conflicts_with = "linux_bin_dir"
    )]
    pub no_linux_bins: bool,
    /// Tree for /alter/freebsd/opt/nanami (default: shared-freebsd/).
    #[arg(long, visible_alias = "shared-freebsd-dir", env = "FREEBSD_BIN_DIR")]
    pub freebsd_bin_dir: Option<PathBuf>,
    /// Omit the shared FreeBSD tree.
    #[arg(
        long,
        visible_alias = "no-shared-freebsd",
        conflicts_with = "freebsd_bin_dir"
    )]
    pub no_freebsd_bins: bool,
    /// Additional payload file, repeatable; accepts paths containing spaces.
    #[arg(long)]
    pub linux_bin: Vec<PathBuf>,
    #[arg(long)]
    pub freebsd_bin: Vec<PathBuf>,
    /// Additional directory tree for /alter/linux; guest symlinks are preserved.
    #[arg(long, env = "LINUX_ROOTFS_DIR")]
    pub linux_rootfs_dir: Option<PathBuf>,
    /// Tar tree for /alter/linux; imported directly, preserving case-sensitive names.
    #[arg(long)]
    pub linux_rootfs_tar: Option<PathBuf>,
    /// Keep numeric guest UID/GID values from a Linux rootfs tar archive.
    #[arg(long, requires = "linux_rootfs_tar")]
    pub linux_rootfs_tar_owners: bool,
    /// Select rootfs apps by their installed name; repeatable.
    #[arg(long)]
    pub rootfs_app: Vec<String>,
    /// External startup configuration for First Alpha (packaged as boot-list).
    #[arg(long)]
    pub boot_list: Option<PathBuf>,
    /// Additional boot module, installed as ./modules/<basename>.
    #[arg(long)]
    pub boot_module: Vec<PathBuf>,
    #[arg(long)]
    pub skip_cpp: bool,
    /// Build the native graphics libraries for x86_64 services. Device selection happens at boot.
    #[arg(long)]
    pub graphics: bool,
    #[arg(long)]
    pub verbose: bool,
    /// Print actions without building, writing files, or starting QEMU.
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub offline: bool,
}
impl Common {
    pub fn platform(&self) -> anyhow::Result<Platform> {
        let p = self.platform.unwrap_or(match self.arch {
            Arch::X86_64 => Platform::Pc99,
            Arch::Aarch64 => Platform::Qemu,
        });
        anyhow::ensure!(
            matches!(
                (self.arch, p),
                (Arch::X86_64, Platform::Pc99) | (Arch::Aarch64, Platform::Qemu | Platform::Rpi4b)
            ),
            "unsupported architecture/platform pair"
        );
        Ok(p)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Network {
    User,
    Bridged,
    None,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Storage {
    Usb,
    Ahci,
    Virtio,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Gpu {
    Virtio,
    Std,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Nic {
    Virtio,
    E1000e,
    Igb,
}
#[derive(Clone, Debug, Args)]
pub struct Run {
    #[command(flatten)]
    pub common: Common,
    #[arg(long, conflicts_with = "print_command")]
    pub build: bool,
    #[arg(long)]
    pub qemu: Option<PathBuf>,
    /// Boot another existing disk image without replacing the build artifact.
    #[arg(long, conflicts_with_all = ["build", "output_image"])]
    pub image: Option<PathBuf>,
    /// Print the QEMU argument vector as JSON and do not launch/write firmware.
    #[arg(long)]
    pub print_command: bool,
    #[arg(long, default_value = "4G")]
    pub memory: String,
    #[arg(long, default_value = "4", value_parser = clap::value_parser!(u16).range(1..=64))]
    pub smp: u16,
    #[arg(long, default_value = "auto")]
    pub accel: String,
    /// Override QEMU CPU model (includes +invtsc on supported Intel KVM hosts).
    #[arg(long)]
    pub cpu: Option<String>,
    #[arg(long)]
    pub no_hpet: bool,
    #[arg(long)]
    pub no_usb_input: bool,
    #[arg(long, value_enum, default_value = "usb")]
    pub storage: Storage,
    /// x86_64 display adapter; defaults to virtio-vga. Use std for GOP fallback.
    #[arg(long, value_enum)]
    pub gpu: Option<Gpu>,
    /// Attach an Intel HD Audio playback device. Select a QEMU host backend.
    #[arg(long, num_args = 0..=1, default_missing_value = "auto",
          value_parser = ["auto", "pipewire", "pa", "alsa", "coreaudio", "sdl", "jack", "none"])]
    pub audio: Option<String>,
    /// Record guest playback to a new stereo WAV file without a host sound device.
    #[arg(long, conflicts_with = "audio")]
    pub audio_wav: Option<PathBuf>,
    /// Defaults to user; BRIDGE_IF/--bridge-if selects bridged unless overridden.
    #[arg(long, value_enum, env = "NET_MODE")]
    pub net: Option<Network>,
    /// PCI Ethernet controller model (independent of the host network backend).
    #[arg(long, value_enum, default_value = "virtio")]
    pub nic: Nic,
    /// macOS vmnet interface or Linux bridge.
    #[arg(long, env = "BRIDGE_IF")]
    pub bridge_if: Option<String>,
    #[arg(long, default_value = "tcp:127.0.0.1:1234-:80")]
    pub hostfwd: String,
    #[arg(long)]
    pub pcap: Option<PathBuf>,
    /// Launch QEMU with sudo (never runs build steps as root).
    #[arg(long)]
    pub sudo: bool,
    /// Use a snapshot so guest writes do not alter the boot disk.
    #[arg(long)]
    pub snapshot: bool,
    #[arg(long)]
    pub headless: bool,
    #[arg(long)]
    pub gdb: bool,
    /// Extra QEMU arguments after --, passed as separate arguments without a shell.
    #[arg(last = true)]
    pub extra: Vec<String>,
}
impl Run {
    pub fn network(&self) -> Network {
        self.net.unwrap_or(if self.bridge_if.is_some() {
            Network::Bridged
        } else if self.common.arch == Arch::Aarch64 {
            Network::None
        } else {
            Network::User
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_with_spaces_and_repeatable_payloads_are_not_shell_parsed() {
        let cli = Cli::try_parse_from([
            "xtask",
            "build",
            "--linux-bin",
            "C:\\my files\\doom.elf",
            "--linux-bin",
            "lua",
        ])
        .unwrap();
        let Task::Build(args) = cli.task else {
            panic!()
        };
        assert_eq!(args.linux_bin.len(), 2);
        assert_eq!(args.linux_bin[0], PathBuf::from("C:\\my files\\doom.elf"));
    }
    #[test]
    fn shared_tree_selectors_and_omit_flags_are_independent() {
        let cli = Cli::try_parse_from([
            "xtask",
            "rootfs",
            "--shared-linux-dir",
            "/linux tree",
            "--shared-freebsd-dir",
            "/freebsd tree",
        ])
        .unwrap();
        let Task::Rootfs(args) = cli.task else {
            panic!()
        };
        assert_eq!(args.linux_bin_dir, Some(PathBuf::from("/linux tree")));
        assert_eq!(args.freebsd_bin_dir, Some(PathBuf::from("/freebsd tree")));
        let cli = Cli::try_parse_from([
            "xtask",
            "rootfs",
            "--no-shared-linux",
            "--no-shared-freebsd",
        ])
        .unwrap();
        let Task::Rootfs(args) = cli.task else {
            panic!()
        };
        assert!(args.no_linux_bins && args.no_freebsd_bins);
        assert!(Cli::try_parse_from([
            "xtask",
            "rootfs",
            "--freebsd-bin-dir",
            "/tree",
            "--no-freebsd-bins",
        ])
        .is_err());
    }

    #[test]
    fn run_does_not_build_unless_requested() {
        let cli = Cli::try_parse_from(["xtask", "run"]).unwrap();
        let Task::Run(args) = cli.task else { panic!() };
        assert!(!args.build);
        assert!(!args.common.rebuild_rootfs);
    }
    #[test]
    fn bridge_if_selects_bridged_but_explicit_mode_wins() {
        for (tail, expected) in [
            (vec!["--bridge-if", "en0"], Network::Bridged),
            (vec!["--bridge-if", "en0", "--net", "none"], Network::None),
        ] {
            let cli = Cli::try_parse_from(["xtask", "run"].into_iter().chain(tail)).unwrap();
            let Task::Run(args) = cli.task else { panic!() };
            assert_eq!(args.network(), expected);
        }
    }
    #[test]
    fn rejects_invalid_cpu_counts_and_platforms() {
        assert!(Cli::try_parse_from(["xtask", "run", "--smp", "0"]).is_err());
        let cli =
            Cli::try_parse_from(["xtask", "build", "--arch", "aarch64", "--platform", "pc99"])
                .unwrap();
        let Task::Build(args) = cli.task else {
            panic!()
        };
        assert!(args.platform().is_err());
    }
}
