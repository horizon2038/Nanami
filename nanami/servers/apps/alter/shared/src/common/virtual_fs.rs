use nanami_runtime::Word;

use crate::arch::PROC_VERSION;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum VirtualNode {
    Root = 1,
    Dev,
    DevInput,
    DevNull,
    DevZero,
    DevTty,
    DevKeyboard,
    DevMouse,
    DevFramebuffer,
    Proc,
    ProcSelf,
    ProcSelfExe,
    ProcVersion,
    ProcCpuInfo,
    ProcMemInfo,
    Sys,
    SysClass,
    SysClassInput,
    SysClassGraphics,
    Tmp,
    Temp,
    RootBin,
    RootEtc,
    RootUsr,
    RootSbin,
    ProcNet,
    ProcNetArp,
    ResolvConf,
    Hosts,
    DevPtmx,
    DevPts,
    DevConsole,
    DevPs2Mouse,
    ProcProcess,
    ProcTask,
    ProcStat,
    ProcStatus,
    ProcCmdline,
    ProcComm,
    ProcStatm,
    ProcUptime,
    DevDri,
    DevDrm,
    SysClassDrm,
    SysDrmCard,
    SysDrmDev,
    SysDrmUevent,
    ProcMounts,
    ProcSystemStat,
    DevRandom,
    DevUrandom,
    ProcMaps = 52,
    ProcMountInfo,
    DevShm,
    ProcFd,
    ProcFdEntry,
    ProcSys,
    ProcSysFs,
    ProcSysFsInotify,
    ProcMaxUserWatches,
    ProcSysKernel,
    ProcCapLastCap,
    ProcUidMap,
    ProcGidMap,
    ProcSetgroups,
    ProcNamespaces,
    ProcUserNamespace,
    ProcPidNamespace,
    ProcFdInfo,
}

pub const PROC_ROOT_ENTRIES: Word = 9;

impl VirtualNode {
    pub const fn is_namespace(self) -> bool {
        matches!(self, Self::ProcUserNamespace | Self::ProcPidNamespace)
    }

    pub const fn id(self) -> Word {
        self as Word
    }

    pub const fn from_id(id: Word) -> Option<Self> {
        match id {
            1 => Some(Self::Root),
            2 => Some(Self::Dev),
            3 => Some(Self::DevInput),
            4 => Some(Self::DevNull),
            5 => Some(Self::DevZero),
            6 => Some(Self::DevTty),
            7 => Some(Self::DevKeyboard),
            8 => Some(Self::DevMouse),
            9 => Some(Self::DevFramebuffer),
            10 => Some(Self::Proc),
            11 => Some(Self::ProcSelf),
            12 => Some(Self::ProcSelfExe),
            13 => Some(Self::ProcVersion),
            14 => Some(Self::ProcCpuInfo),
            15 => Some(Self::ProcMemInfo),
            16 => Some(Self::Sys),
            17 => Some(Self::SysClass),
            18 => Some(Self::SysClassInput),
            19 => Some(Self::SysClassGraphics),
            20 => Some(Self::Tmp),
            21 => Some(Self::Temp),
            22 => Some(Self::RootBin),
            23 => Some(Self::RootEtc),
            24 => Some(Self::RootUsr),
            25 => Some(Self::RootSbin),
            26 => Some(Self::ProcNet),
            27 => Some(Self::ProcNetArp),
            28 => Some(Self::ResolvConf),
            29 => Some(Self::Hosts),
            30 => Some(Self::DevPtmx),
            31 => Some(Self::DevPts),
            32 => Some(Self::DevConsole),
            33 => Some(Self::DevPs2Mouse),
            34 => Some(Self::ProcProcess),
            35 => Some(Self::ProcTask),
            36 => Some(Self::ProcStat),
            37 => Some(Self::ProcStatus),
            38 => Some(Self::ProcCmdline),
            39 => Some(Self::ProcComm),
            40 => Some(Self::ProcStatm),
            41 => Some(Self::ProcUptime),
            42 => Some(Self::DevDri),
            43 => Some(Self::DevDrm),
            44 => Some(Self::SysClassDrm),
            45 => Some(Self::SysDrmCard),
            46 => Some(Self::SysDrmDev),
            47 => Some(Self::SysDrmUevent),
            48 => Some(Self::ProcMounts),
            49 => Some(Self::ProcSystemStat),
            50 => Some(Self::DevRandom),
            51 => Some(Self::DevUrandom),
            52 => Some(Self::ProcMaps),
            53 => Some(Self::ProcMountInfo),
            54 => Some(Self::DevShm),
            55 => Some(Self::ProcFd),
            56 => Some(Self::ProcFdEntry),
            57 => Some(Self::ProcSys),
            58 => Some(Self::ProcSysFs),
            59 => Some(Self::ProcSysFsInotify),
            60 => Some(Self::ProcMaxUserWatches),
            61 => Some(Self::ProcSysKernel),
            62 => Some(Self::ProcCapLastCap),
            63 => Some(Self::ProcUidMap),
            64 => Some(Self::ProcGidMap),
            65 => Some(Self::ProcSetgroups),
            66 => Some(Self::ProcNamespaces),
            67 => Some(Self::ProcUserNamespace),
            68 => Some(Self::ProcPidNamespace),
            69 => Some(Self::ProcFdInfo),
            _ => None,
        }
    }

    // These virtual devices never consult a queue or modify a file offset.
    // A zero-producing read still needs a checked guest write.
    pub const fn reads_as_eof(self) -> bool {
        matches!(self, Self::DevNull)
    }

    pub const fn discards_writes(self) -> bool {
        matches!(self, Self::DevNull | Self::DevZero)
    }

    pub const fn is_random_device(self) -> bool {
        matches!(self, Self::DevRandom | Self::DevUrandom)
    }

    pub const fn is_directory(self) -> bool {
        matches!(
            self,
            Self::Root
                | Self::Dev
                | Self::DevInput
                | Self::DevPts
                | Self::DevShm
                | Self::DevDri
                | Self::SysClassDrm
                | Self::SysDrmCard
                | Self::Proc
                | Self::ProcSelf
                | Self::ProcProcess
                | Self::ProcTask
                | Self::ProcNamespaces
                | Self::ProcFdInfo
                | Self::ProcFd
                | Self::Sys
                | Self::SysClass
                | Self::SysClassInput
                | Self::SysClassGraphics
                | Self::Tmp
                | Self::Temp
                | Self::RootBin
                | Self::RootEtc
                | Self::RootUsr
                | Self::RootSbin
                | Self::ProcNet
                | Self::ProcSys
                | Self::ProcSysFs
                | Self::ProcSysKernel
                | Self::ProcSysFsInotify
        )
    }

    pub const fn is_regular_file(self) -> bool {
        matches!(
            self,
            Self::ProcSelfExe
                | Self::ProcVersion
                | Self::ProcMaxUserWatches
                | Self::ProcCapLastCap
                | Self::ProcCpuInfo
                | Self::ProcMemInfo
                | Self::ProcMounts
                | Self::ProcMountInfo
                | Self::ProcSystemStat
                | Self::ProcNetArp
                | Self::ProcStat
                | Self::ProcStatus
                | Self::ProcCmdline
                | Self::ProcComm
                | Self::ProcStatm
                | Self::ProcUidMap
                | Self::ProcGidMap
                | Self::ProcSetgroups
                | Self::ProcUserNamespace
                | Self::ProcPidNamespace
                | Self::ProcMaps
                | Self::ProcUptime
                | Self::ResolvConf
                | Self::Hosts
                | Self::SysDrmDev
                | Self::SysDrmUevent
        )
    }
}

#[derive(Clone, Copy)]
pub struct DirectoryEntry {
    pub name: &'static [u8],
    pub node: VirtualNode,
}

// These mounts exist in every guest root. Ordinary root entries come from VFS.
const PRIVATE_ROOT_MOUNTS: &[DirectoryEntry] = &[
    DirectoryEntry {
        name: b"dev",
        node: VirtualNode::Dev,
    },
    DirectoryEntry {
        name: b"proc",
        node: VirtualNode::Proc,
    },
    DirectoryEntry {
        name: b"sys",
        node: VirtualNode::Sys,
    },
];

// /temp aliases /tmp only in the legacy personality root. A private OCI root
// may have its own /temp, or none; never invent or shadow that disk entry.
pub const ROOT_MOUNTS: &[DirectoryEntry] = &[
    PRIVATE_ROOT_MOUNTS[0],
    PRIVATE_ROOT_MOUNTS[1],
    PRIVATE_ROOT_MOUNTS[2],
    DirectoryEntry {
        name: b"temp",
        node: VirtualNode::Temp,
    },
];

pub fn root_mounts(private_root: bool) -> &'static [DirectoryEntry] {
    if private_root {
        PRIVATE_ROOT_MOUNTS
    } else {
        ROOT_MOUNTS
    }
}

pub fn lookup(path: &[u8], graphics_enabled: bool) -> Option<VirtualNode> {
    match path {
        b"/dev/dri" if graphics_enabled => Some(VirtualNode::DevDri),
        b"/dev/dri/card0" if graphics_enabled => Some(VirtualNode::DevDrm),
        b"/sys/class/drm" if graphics_enabled => Some(VirtualNode::SysClassDrm),
        b"/sys/class/drm/card0" if graphics_enabled => Some(VirtualNode::SysDrmCard),
        b"/sys/class/drm/card0/dev" if graphics_enabled => Some(VirtualNode::SysDrmDev),
        b"/sys/class/drm/card0/uevent" if graphics_enabled => Some(VirtualNode::SysDrmUevent),
        b"/" => Some(VirtualNode::Root),
        b"/dev" => Some(VirtualNode::Dev),
        // An empty directory on the virtual device filesystem. statfs on
        // this mount reports no capacity for named shared-memory files.
        b"/dev/shm" => Some(VirtualNode::DevShm),
        b"/dev/ptmx" | b"/dev/pts/ptmx" => Some(VirtualNode::DevPtmx),
        b"/dev/pts" => Some(VirtualNode::DevPts),
        b"/dev/input" => Some(VirtualNode::DevInput),
        b"/dev/null" => Some(VirtualNode::DevNull),
        b"/dev/zero" => Some(VirtualNode::DevZero),
        b"/dev/random" => Some(VirtualNode::DevRandom),
        b"/dev/urandom" => Some(VirtualNode::DevUrandom),
        b"/dev/tty0" | b"/dev/tty1" | b"/dev/console" if graphics_enabled => {
            Some(VirtualNode::DevConsole)
        }
        b"/dev/input/mice" | b"/dev/psaux" | b"/dev/mouse" if graphics_enabled => {
            Some(VirtualNode::DevPs2Mouse)
        }
        b"/dev/tty" | b"/dev/console" | b"/dev/tty0" => Some(VirtualNode::DevTty),
        b"/dev/input/event0" => Some(VirtualNode::DevKeyboard),
        b"/dev/input/event1" => Some(VirtualNode::DevMouse),
        b"/dev/fb0" if graphics_enabled => Some(VirtualNode::DevFramebuffer),
        b"/proc" => Some(VirtualNode::Proc),
        b"/proc/self" => Some(VirtualNode::ProcSelf),
        b"/proc/self/exe" => Some(VirtualNode::ProcSelfExe),
        b"/proc/version" => Some(VirtualNode::ProcVersion),
        b"/proc/cpuinfo" => Some(VirtualNode::ProcCpuInfo),
        b"/proc/stat" => Some(VirtualNode::ProcSystemStat),
        b"/proc/sys" => Some(VirtualNode::ProcSys),
        b"/proc/sys/kernel" => Some(VirtualNode::ProcSysKernel),
        b"/proc/sys/kernel/cap_last_cap" => Some(VirtualNode::ProcCapLastCap),
        b"/proc/sys/fs" => Some(VirtualNode::ProcSysFs),
        b"/proc/sys/fs/inotify" => Some(VirtualNode::ProcSysFsInotify),
        b"/proc/sys/fs/inotify/max_user_watches" => Some(VirtualNode::ProcMaxUserWatches),
        b"/proc/meminfo" => Some(VirtualNode::ProcMemInfo),
        b"/proc/self/mountinfo" => Some(VirtualNode::ProcMountInfo),
        b"/proc/mounts" | b"/proc/self/mounts" => Some(VirtualNode::ProcMounts),
        b"/proc/uptime" => Some(VirtualNode::ProcUptime),
        b"/proc/net" | b"/proc/self/net" => Some(VirtualNode::ProcNet),
        b"/proc/net/arp" | b"/proc/self/net/arp" => Some(VirtualNode::ProcNetArp),
        b"/sys" => Some(VirtualNode::Sys),
        b"/sys/class" => Some(VirtualNode::SysClass),
        b"/sys/class/input" => Some(VirtualNode::SysClassInput),
        b"/sys/class/input/event0" => Some(VirtualNode::DevKeyboard),
        b"/sys/class/input/event1" => Some(VirtualNode::DevMouse),
        b"/sys/class/graphics" if graphics_enabled => Some(VirtualNode::SysClassGraphics),
        b"/sys/class/graphics/fb0" if graphics_enabled => Some(VirtualNode::DevFramebuffer),
        _ => None,
    }
}

pub fn directory_entry(
    directory: VirtualNode,
    index: usize,
    graphics_enabled: bool,
) -> Option<DirectoryEntry> {
    let entry = match directory {
        VirtualNode::Root => *ROOT_MOUNTS.get(index)?,
        VirtualNode::Dev => match index {
            0 => DirectoryEntry {
                name: b"input",
                node: VirtualNode::DevInput,
            },
            1 => DirectoryEntry {
                name: b"null",
                node: VirtualNode::DevNull,
            },
            2 => DirectoryEntry {
                name: b"zero",
                node: VirtualNode::DevZero,
            },
            3 => DirectoryEntry {
                name: b"tty",
                node: VirtualNode::DevTty,
            },
            4 => DirectoryEntry {
                name: b"ptmx",
                node: VirtualNode::DevPtmx,
            },
            5 => DirectoryEntry {
                name: b"pts",
                node: VirtualNode::DevPts,
            },
            6 => DirectoryEntry { name: b"random", node: VirtualNode::DevRandom },
            7 => DirectoryEntry { name: b"urandom", node: VirtualNode::DevUrandom },
            8 if graphics_enabled => DirectoryEntry {
                name: b"fb0",
                node: VirtualNode::DevFramebuffer,
            },
            9 | 10 if graphics_enabled => DirectoryEntry {
                name: if index == 9 { b"tty0" } else { b"tty1" },
                node: VirtualNode::DevConsole,
            },
            11 if graphics_enabled => DirectoryEntry { name: b"dri", node: VirtualNode::DevDri },
            i if i == if graphics_enabled { 12 } else { 8 } =>
                DirectoryEntry { name: b"shm", node: VirtualNode::DevShm },
            _ => return None,
        },
        VirtualNode::DevInput => match index {
            0 => DirectoryEntry {
                name: b"event0",
                node: VirtualNode::DevKeyboard,
            },
            1 => DirectoryEntry {
                name: b"event1",
                node: VirtualNode::DevMouse,
            },
            2 if graphics_enabled => DirectoryEntry {
                name: b"mice",
                node: VirtualNode::DevPs2Mouse,
            },
            _ => return None,
        },
        VirtualNode::Proc => match index {
            0 => DirectoryEntry {
                name: b"self",
                node: VirtualNode::ProcSelf,
            },
            1 => DirectoryEntry {
                name: b"version",
                node: VirtualNode::ProcVersion,
            },
            2 => DirectoryEntry {
                name: b"cpuinfo",
                node: VirtualNode::ProcCpuInfo,
            },
            3 => DirectoryEntry {
                name: b"meminfo",
                node: VirtualNode::ProcMemInfo,
            },
            4 => DirectoryEntry {
                name: b"net",
                node: VirtualNode::ProcNet,
            },
            5 => DirectoryEntry {
                name: b"uptime",
                node: VirtualNode::ProcUptime,
            },
            6 => DirectoryEntry { name: b"mounts", node: VirtualNode::ProcMounts },
            7 => DirectoryEntry { name: b"stat", node: VirtualNode::ProcSystemStat },
            8 => DirectoryEntry { name: b"sys", node: VirtualNode::ProcSys },
            _ => return None,
        },
        VirtualNode::ProcSys if index == 0 => DirectoryEntry {
            name: b"fs",
            node: VirtualNode::ProcSysFs,
        },
        VirtualNode::ProcSys if index == 1 => DirectoryEntry {
            name: b"kernel",
            node: VirtualNode::ProcSysKernel,
        },
        VirtualNode::ProcSysKernel if index == 0 => DirectoryEntry {
            name: b"cap_last_cap",
            node: VirtualNode::ProcCapLastCap,
        },
        VirtualNode::ProcSysFs if index == 0 => DirectoryEntry {
            name: b"inotify",
            node: VirtualNode::ProcSysFsInotify,
        },
        VirtualNode::ProcSysFsInotify if index == 0 => DirectoryEntry {
            name: b"max_user_watches",
            node: VirtualNode::ProcMaxUserWatches,
        },
        VirtualNode::ProcSelf => match index {
            2 => DirectoryEntry { name: b"mounts", node: VirtualNode::ProcMounts },
            3 => DirectoryEntry { name: b"mountinfo", node: VirtualNode::ProcMountInfo },
            0 => DirectoryEntry {
                name: b"exe",
                node: VirtualNode::ProcSelfExe,
            },
            1 => DirectoryEntry {
                name: b"net",
                node: VirtualNode::ProcNet,
            },
            _ => return None,
        },
        VirtualNode::ProcNet => match index {
            0 => DirectoryEntry {
                name: b"arp",
                node: VirtualNode::ProcNetArp,
            },
            _ => return None,
        },
        VirtualNode::Sys => match index {
            0 => DirectoryEntry {
                name: b"class",
                node: VirtualNode::SysClass,
            },
            _ => return None,
        },
        VirtualNode::SysClass => match index {
            0 => DirectoryEntry {
                name: b"input",
                node: VirtualNode::SysClassInput,
            },
            1 if graphics_enabled => DirectoryEntry {
                name: b"graphics",
                node: VirtualNode::SysClassGraphics,
            },
            2 if graphics_enabled => DirectoryEntry { name: b"drm", node: VirtualNode::SysClassDrm },
            _ => return None,
        },
        VirtualNode::SysClassInput => match index {
            0 => DirectoryEntry {
                name: b"event0",
                node: VirtualNode::DevKeyboard,
            },
            1 => DirectoryEntry {
                name: b"event1",
                node: VirtualNode::DevMouse,
            },
            _ => return None,
        },
        VirtualNode::SysClassGraphics if graphics_enabled => match index {
            0 => DirectoryEntry {
                name: b"fb0",
                node: VirtualNode::DevFramebuffer,
            },
            _ => return None,
        },
        VirtualNode::DevDri if graphics_enabled => {
            if index != 0 { return None; }
            DirectoryEntry { name: b"card0", node: VirtualNode::DevDrm }
        }
        VirtualNode::SysClassDrm if graphics_enabled => {
            if index != 0 { return None; }
            DirectoryEntry { name: b"card0", node: VirtualNode::SysDrmCard }
        }
        VirtualNode::SysDrmCard if graphics_enabled => match index {
            0 => DirectoryEntry { name: b"dev", node: VirtualNode::SysDrmDev },
            1 => DirectoryEntry { name: b"uevent", node: VirtualNode::SysDrmUevent },
            _ => return None,
        },
        _ => return None,
    };
    Some(entry)
}

pub fn mount_info(readonly: bool) -> &'static [u8] {
    // Stable mount IDs in the guest namespace. Never expose the host tree.
    macro_rules! mounts {
        ($root:literal) => { concat!(
            "1 1 0:1 / / ", $root, " - ext2 nanami ", $root, "\n",
            "2 1 0:2 / /proc ro - proc proc ro\n",
            "3 1 0:3 / /dev rw - devtmpfs dev rw\n",
            "4 1 0:4 / /sys ro - sysfs sys ro\n",
            "5 3 0:5 / /dev/pts rw - devpts devpts rw\n",
        ).as_bytes() };
    }
    if readonly { mounts!("ro") } else { mounts!("rw") }
}

pub fn static_file(node: VirtualNode) -> Option<&'static [u8]> {
    match node {
        VirtualNode::ProcVersion => Some(PROC_VERSION),
        VirtualNode::ProcMountInfo => Some(mount_info(false)),
        VirtualNode::ProcMounts => Some(b"nanami / ext2 rw 0 0\nproc /proc proc ro 0 0\ndev /dev devtmpfs rw 0 0\nsys /sys sysfs ro 0 0\n"),
        VirtualNode::Hosts => Some(b"127.0.0.1 localhost\n"),
        VirtualNode::SysDrmDev => Some(b"226:0\n"),
        VirtualNode::SysDrmUevent => Some(b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\n"),
        _ => None,
    }
}

/// Defaults only: a real rootfs file always takes precedence.
pub fn fallback_file(path: &[u8]) -> Option<VirtualNode> {
    match path {
        b"/etc/resolv.conf" => Some(VirtualNode::ResolvConf),
        b"/etc/hosts" => Some(VirtualNode::Hosts),
        _ => None,
    }
}
