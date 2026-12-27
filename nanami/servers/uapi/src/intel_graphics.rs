//! PCI identity shared by policy and Intel graphics. Gen9 includes the
//! refreshes using the same command streamers. Cross-checked against Linux
//! v6.12 include/drm/intel/i915_pciids.h and drivers/gpu/drm/i915/i915_pci.c.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generation {
    Skylake,
    KabyLake,
    CoffeeLake,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoEngines {
    Single,
    Dual,
}

/// Gen8 shares command submission machinery with Gen9, but does not have
/// the Gen9 universal plane layout or its per-engine MOCS registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Broadwell,
    Gen9(Generation),
}

pub fn inventory(device: u16) -> Option<(Platform, VideoEngines)> {
    // BDW GT1, GT2 and GT3. Exclude reserved GT bins and Cherryview.
    if matches!(device & 15, 2 | 6 | 10 | 11 | 13 | 14) {
        match device >> 4 {
            0x160 | 0x161 => return Some((Platform::Broadwell, VideoEngines::Single)),
            0x162 => return Some((Platform::Broadwell, VideoEngines::Dual)),
            _ => {}
        }
    }
    gen9(device).map(|(gen, video)| (Platform::Gen9(gen), video))
}

pub fn platform(vendor: u16, device: u16, class: u32) -> Option<Platform> {
    if vendor != 0x8086 || !matches!(class >> 8, 0x0300 | 0x0302 | 0x0380) {
        return None;
    }
    inventory(device).map(|(platform, _)| platform)
}

/// A display-only image must not bind a controller it cannot drive.
pub fn supported(vendor: u16, device: u16, class: u32, render: bool) -> Option<Platform> {
    platform(vendor, device, class).filter(|_| render || display_inventory(device).is_some())
}

/// Shared by PCI discovery and the driver. Ordinary images keep their
/// existing display-only inventory unless a render probe is requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderProbe {
    Poll,
    RequireMsi,
    PreferMsi,
}

pub fn render_probe(value: Option<&str>) -> Option<RenderProbe> {
    match value {
        Some("1") => Some(RenderProbe::Poll),
        Some("msi") => Some(RenderProbe::RequireMsi),
        Some("auto") => Some(RenderProbe::PreferMsi),
        _ => None,
    }
}

/// Intel PCI device IDs only. Look up generation and reset inventory
/// together so a newly admitted ID cannot silently skip VCS1.
pub fn gen9(device: u16) -> Option<(Generation, VideoEngines)> {
    use Generation::*;
    use VideoEngines::*;
    // i915 maps the Amber Lake variants to different GT families. Whiskey
    // Lake and Comet Lake use the CFL render policy (including VCS1 on
    // WHL GT3). Require IDs common to i915 and the pinned Mesa PCI table.
    // Keep these additional parts opt-in alongside Broadwell.
    match device {
        0x591c | 0x87c0 => Some((KabyLake, Single)),
        0x87ca | 0x3ea0 | 0x3ea1 | 0x3ea3 | 0x3ea4 => Some((CoffeeLake, Single)),
        0x3ea2 => Some((CoffeeLake, Dual)),
        0x9b21 | 0x9b41 | 0x9ba2 | 0x9ba4 | 0x9ba5 | 0x9ba8 | 0x9baa | 0x9bac | 0x9bc2
        | 0x9bc4 | 0x9bc5 | 0x9bc6 | 0x9bc8 | 0x9bca | 0x9bcc | 0x9be6 | 0x9bf6 => {
            Some((CoffeeLake, Single))
        }
        _ => display_inventory(device),
    }
}

/// Preserve the original selection policy of images without Intel RCS.
fn display_inventory(device: u16) -> Option<(Generation, VideoEngines)> {
    use Generation::*;
    use VideoEngines::*;
    Some(match device {
        0x1906 | 0x1913 | 0x190e | 0x1915 | 0x1902 | 0x190a | 0x190b | 0x1917 | 0x1916 | 0x1921
        | 0x191e | 0x1912 | 0x191a | 0x191b | 0x191d => (Skylake, Single),
        0x1923 | 0x1926 | 0x1927 | 0x192a | 0x192b | 0x192d | 0x1932 | 0x193a | 0x193b | 0x193d =>
            (Skylake, Dual),
        0x5906 | 0x5913 | 0x590e | 0x5915 | 0x5902 | 0x5908 | 0x590a | 0x590b | 0x5916 | 0x5921
        | 0x591e | 0x5912 | 0x5917 | 0x591a | 0x591b | 0x591d => (KabyLake, Single),
        0x5926 | 0x5923 | 0x5927 | 0x593b => (KabyLake, Dual),
        0x3e90 | 0x3e93 | 0x3e99 | 0x3e91 | 0x3e92 | 0x3e96 | 0x3e98 | 0x3e9a | 0x3e9c | 0x3e94
        | 0x3e9b | 0x3ea9 => (CoffeeLake, Single),
        0x3ea5 | 0x3ea6 | 0x3ea7 | 0x3ea8 => (CoffeeLake, Dual),
        _ => return None,
    })
}

pub fn generation(vendor: u16, device: u16, class: u32) -> Option<Generation> {
    match platform(vendor, device, class)? {
        Platform::Broadwell => None,
        Platform::Gen9(generation) => Some(generation),
    }
}
