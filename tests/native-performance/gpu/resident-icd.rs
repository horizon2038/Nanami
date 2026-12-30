//! Trusted Linux integration only. The engine never executes opcodes.
//! Inspect live Mesa batches in the driver's own VM. Reject the actual
//! draw to verify failure propagation independently from compilation.
use super::*;
use std::{
    env,
    ffi::{c_char, c_void, CString},
    path::{Path, PathBuf},
    process::Command,
};

#[link(name = "dl")]
extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

unsafe fn load(path: &Path, name: &std::ffi::CStr) -> *mut c_void {
    let file = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let library = dlopen(file.as_ptr(), 2);
    if library.is_null() {
        panic!(
            "loading {path:?}: {:?}",
            std::ffi::CStr::from_ptr(dlerror())
        );
    }
    let symbol = dlsym(library, name.as_ptr());
    assert!(!symbol.is_null(), "{name:?}");
    symbol
}

type Consumer = unsafe extern "C" fn(*mut c_void) -> i32;
type Run = unsafe extern "C" fn(
    *const Api,
    *const crate::mesa::abi::Physical,
    Consumer,
    *mut c_void,
) -> i32;
type Main = unsafe extern "C" fn(i32, *mut *const c_char) -> i32;

unsafe fn init_runtime(icd: &Path) {
    use crate::mesa::system::System;
    use std::{io::Write, sync::OnceLock, time::Instant};
    extern "C" fn now_ns() -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }
    unsafe extern "C" fn write(bytes: *const u8, len: usize) {
        let _ = std::io::stderr().write_all(std::slice::from_raw_parts(bytes, len));
    }
    extern "C" fn fatal(reason: isize) -> ! {
        eprintln!("NNM native fatal {reason}");
        std::process::abort()
    }
    extern "C" fn unsupported(op: isize) {
        eprintln!("NNM native unsupported {op}");
    }
    type Init = unsafe extern "C" fn(*const System) -> i32;
    let init = std::mem::transmute::<_, Init>(load(icd, c"nanami_intel_init"));
    let api = System::new(now_ns, write, fatal, Some(unsupported));
    assert_ne!(init(ptr::null()), 0);
    assert_eq!(init(&api), 0);
    assert_ne!(init(&api), 0);
}

unsafe extern "C" fn consume(arg: *mut c_void) -> i32 {
    let main = std::mem::transmute::<_, Main>(arg);
    let mode = match env::var("NANAMI_RESIDENT_CHECK").as_deref() {
        Ok("compile") => c"compile".as_ptr(),
        Ok("future") => c"future".as_ptr(),
        Ok("timestamp") => c"timestamp".as_ptr(),
        Ok("record") => c"record".as_ptr(),
        Ok("timeline") => c"timeline".as_ptr(),
        Ok("transfer") => c"transfer".as_ptr(),
        _ => ptr::null(),
    };
    let mut args = [c"vk-check".as_ptr(), c"intel".as_ptr(), mode, ptr::null()];
    main(if mode.is_null() { 2 } else { 3 }, args.as_mut_ptr())
}

fn child(icd: &Path, fixture: &Path) {
    let hw = reset();
    let check = env::var("NANAMI_RESIDENT_CHECK").unwrap();
    let split = check == "fragmented";
    let no_gpu = check == "no-writes" || split;
    let seen = std::cell::Cell::new(0);
    let pci = u16::from_str_radix(&env::var("NANAMI_TEST_PCI").unwrap(), 16).unwrap();
    let (platform, video) = nanami_uapi::intel_graphics::inventory(pci).unwrap();
    // Keep the backing alive through both adapter shutdowns.
    const BUDGET: usize = 128 << 20;
    let mut storage = Vec::new();
    let mut vm = Resident::new(
        1,
        BUDGET,
        Inspector {
            tables: ppgtt::PageTables::for_render(8, platform).unwrap(),
            inspect: |root, batch| {
                let local = hw.0.borrow().ppgtt(root, batch);
                let opcode = unsafe { *(local as *const u32) };
                assert_ne!(opcode, 0);
                seen.set(seen.get() + 1);
                eprintln!("NNM RESIDENT batch={} first={opcode:08x}", seen.get());
                // The pinned Gen9 ANV init batch really requests
                // CS_CHICKEN1 via MI_LOAD_REGISTER_IMM. Keep this check
                // independent of the model for RING_FORCE_TO_NONPRIV.
                if seen.get() == 1 && nanami_uapi::intel_graphics::gen9(pci).is_some() {
                    let words = unsafe {
                        std::slice::from_raw_parts(local as *const u32, (PAGE - batch % PAGE) / 4)
                    };
                    let end = words.iter().position(|w| *w == 0x0500_0000).unwrap();
                    assert!(words[..end].windows(3).any(|p| {
                        p[0] == 0x1100_0001 && p[1] == 0x2580 && p[2] & 0x0006_0000 != 0
                    }));
                }
                if seen.get() == 1 || check != "submit" {
                    // Only the submission-failure control injects device loss.
                    Retirement::Retired
                } else {
                    Retirement::Uncertain(RequestError::Transport)
                }
            },
        },
    );
    if split {
        // Fill the pool with independent grants, then close every handle.
        // A larger BO must cross a gap in the physical address space.
        const SIZE: usize = 256 << 10;
        storage.resize(BUDGET + PAGE, 0u8);
        let start = (storage.as_mut_ptr() as Word).next_multiple_of(PAGE);
        let mut handles = Vec::new();
        for local in (start..start + BUDGET).step_by(SIZE) {
            hw.0.borrow_mut().next_physical += PAGE;
            hw.0.borrow_mut().next_grant = Some(Memory {
                local, bytes: SIZE, physical: 0, release: |_, _| {},
            });
            let (handle, bytes) = vm.create(SIZE).unwrap();
            assert_eq!(bytes, SIZE);
            handles.push(handle);
        }
        for handle in handles { vm.close(handle).unwrap(); }
        assert!(vm.drained() && hw.0.borrow().partitions.is_empty());
        let pool = vm.buffer_memory().unwrap();
        assert_eq!((pool.live, pool.reserved), (0, pool.budget));
    }
    let identity = crate::topology::Identity::read(0x8086, pci, 0x030000, |offset| {
        Ok(if offset == 0 {
            (pci as u32) << 16 | 0x8086
        } else {
            0x0300_000b
        })
    })
    .unwrap();
    // Build the private inventory through the real fuse parser, preserving
    // disabled EUs. No libdrm device, preloaded shim or host ioctl.
    let slices = match video {
        nanami_uapi::intel_graphics::VideoEngines::Single => 1,
        nanami_uapi::intel_graphics::VideoEngines::Dual => 3,
    };
    // Model two subslices per slice for each family, not the nominal
    // core count of a particular SKU. Real devices use the live fuse.
    let disable = if identity.platform == crate::topology::Platform::Broadwell {
        4 << 21
    } else {
        12 << 20
    };
    hw.0.borrow_mut().regs.insert(0x9120, slices << 25 | disable);
    hw.0.borrow_mut().regs.insert(0x9134, 0x00800001);
    let topology = crate::topology::Topology::read(&hw, identity.platform, identity.revision).unwrap();
    eprintln!("NNM clock-hz={}", topology.timestamp_hz);
    let physical = vm
        .physical(nanami_uapi::pci::Address::new(1, 2, 0), identity, &topology)
        .unwrap();
    unsafe {
        if env::var_os("NANAMI_TEST_NATIVE_ICD").is_some() {
            init_runtime(icd);
        }
        let run = std::mem::transmute::<_, Run>(load(icd, c"nanami_intel_run"));
        if no_gpu {
            // Pretend every command retired without executing it. The
            // production checker must reject even this clean completion.
            use crate::mesa::system::Report;
            let probe = std::mem::transmute::<_, Consumer>(load(icd, c"nanami_intel_probe"));
            let mut report = Report::default();
            let result = vm.with_api(|api| {
                run(api, &physical, probe, ptr::from_mut(&mut report).cast())
            });
            eprintln!("NNM no GPU writes status={result} {report:?}");
            assert!(!report.verified(result, pci));
            assert_eq!(result, -1000011001); // VK_ERROR_VALIDATION_FAILED_EXT
            assert_eq!((report.phase, report.vendor, report.pci), (10, 0x8086, pci as u32));
            assert_eq!((report.checked, report.bad_index, report.actual), (0, 0, 0x5a5a5a5a));
            assert!(seen.get() >= 2);
            assert!(vm.drained());
            if env::var_os("NANAMI_TEST_VENUS").is_some() {
                let venus = icd.with_file_name(if pci >> 8 == 0x16 {
                    "negative_hasvk.so"
                } else {
                    "negative_anv.so"
                });
                let test = std::mem::transmute::<_, Consumer>(load(&venus, c"nn_renderer_negative"));
                let mut expected = u32::from(pci);
                let before = seen.get();
                let result = vm.with_api(|api| {
                    run(api, &physical, test, ptr::from_mut(&mut expected).cast())
                });
                assert_eq!(result, 30, "Venus must reject the missing fill");
                assert!(seen.get() >= before + 2 && vm.drained());
            }
            if split {
                let pool = vm.buffer_memory().unwrap();
                assert_eq!((pool.live, pool.reserved), (0, pool.budget));
                assert!(hw.0.borrow().partitions.len() > 1);
            }
            return;
        }
        let main = load(fixture, c"nanami_vk_check");
        assert_eq!(vm.with_api(|api| run(api, &physical, consume, main)), 0);
    }
    assert_eq!(check, "compile");
    assert_eq!(seen.get(), 1);
    assert!(vm.drained(), "resident device leaked handles or mappings");
}

#[test]
#[ignore = "requires trusted private Mesa ICDs from nanami/servers/core-services/intel-graphics-server/mesa/build.py"]
fn mesa_resident_device() {
    let fixture =
        PathBuf::from(env::var_os("NANAMI_VK_CHECK").unwrap()).with_file_name("libvk-check.so");
    if let Some(icd) = env::var_os("NANAMI_PRIVATE_ICD") {
        return child(Path::new(&icd), &fixture);
    }
    let root = PathBuf::from(env::var_os("NANAMI_MESA_INTEL").unwrap());
    let directory = root.join("nanami");
    assert!(fixture.is_file());
    for id in 0..=u16::MAX {
        let Some((platform, _)) = nanami_uapi::intel_graphics::inventory(id) else {
            continue;
        };
        let suffix = match platform {
            crate::topology::Platform::Broadwell => "_hasvk",
            crate::topology::Platform::Gen9(_) => "",
        };
        let pci = format!("{id:04x}");
        let icd = directory.join(format!("libvulkan_intel{suffix}.so"));
        let manifest = directory.join(format!("intel{suffix}_devenv_icd.x86_64.json"));
        assert!(icd.is_file() && manifest.is_file());
        let native = env::var_os("NANAMI_TEST_NATIVE_ICD").is_some();
        for check in [
            "compile", "submit", "no-writes", "fragmented", "future", "timestamp", "record", "timeline", "transfer",
        ] {
            let compile = check == "compile";
            if check == "fragmented" && !(native && matches!(id, 0x3e91 | 0x1616)) {
                continue;
            }
            if check == "no-writes" && !native {
                continue;
            }
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "exec_tests::resident::icd::mesa_resident_device",
                "--ignored",
                "--nocapture",
            ])
            .env_remove("LD_PRELOAD")
            .env_remove("INTEL_STUB_GPU_DEVICE_ID")
            .env("NANAMI_PRIVATE_ICD", &icd)
            .env("VK_DRIVER_FILES", &manifest)
            .env("MESA_SHADER_CACHE_DISABLE", "true")
            .env("NANAMI_TEST_PCI", &pci)
            .env("NANAMI_RESIDENT_CHECK", check);
            let run = cmd.output().unwrap();
            let trace = String::from_utf8(run.stderr).unwrap();
            let out = String::from_utf8(run.stdout).unwrap();
            if matches!(check, "record" | "timeline" | "transfer") {
                let expected = if check == "record" {
                    "record pass 0 word 0 expected 0xb0de0000 got 0"
                } else {
                    "transfer mismatch pass=0 batch=0"
                };
                // Retirement and timeline counters alone cannot verify a
                // copy. The warmup must detect the untouched destination.
                assert!(trace.contains("NNM RESIDENT batch=2 "), "{out}\n{trace}");
                assert!(trace.contains(expected), "{out}\n{trace}");
                assert_eq!(run.status.code(), Some(1), "{out}\n{trace}");
                assert!(!out.contains("PASS"), "{out}");
                continue;
            }
            if check == "timestamp" {
                // Let the driver finish recording and posting both timestamp
                // commands. Supplying no query results must fail on warmup.
                let line = trace.lines().find(|s| s.starts_with("Invalid timestamp pair "))
                    .unwrap_or_else(|| panic!("PCI {pci} {out}\n{trace}"));
                assert!(line.contains("frame=0 available=0/0 ticks=0 "), "{line}");
                assert!(trace.contains("NNM RESIDENT batch=2 "), "{trace}");
                let hz: f64 = trace.lines().find_map(|s| s.strip_prefix("NNM clock-hz="))
                    .unwrap().parse::<u32>().unwrap() as f64;
                let ns: f64 = line.split_once("period-ns=").unwrap().1.parse().unwrap();
                assert!((ns * hz - 1e9).abs() < 100.0, "PCI {pci} clock {hz} Hz, {line}");
                assert_eq!(run.status.code(), Some(1), "{out}\n{trace}");
                assert!(!out.contains("PASS"), "{out}");
                continue;
            }
            if check == "future" {
                // The first batch initializes the device. The draw may
                // reach the engine only after the host releases the wait.
                let (pending, released) = trace.split_once("fence pending before host signal")
                    .unwrap_or_else(|| panic!("{out}\n{trace}"));
                assert_eq!(pending.matches("NNM RESIDENT batch=").count(), 1, "{trace}");
                assert!(released.contains("NNM RESIDENT batch=2 "), "{trace}");
                assert!(released.contains("Pixel 0 expected 0xff00ff00 after compute, got 0\n"), "{trace}");
                assert_eq!(run.status.code(), Some(1), "{out}\n{trace}");
                assert!(!out.contains("PASS"), "{out}");
                continue;
            }
            if check == "no-writes" || check == "fragmented" {
                assert!(run.status.success(), "{out}\n{trace}");
                assert!(trace.contains("NNM no GPU writes"), "{trace}");
                assert!(!trace.contains("native unsupported"), "{trace}");
                continue;
            }
            assert_eq!(
                run.status.code(),
                Some(if compile { 0 } else { 1 }),
                "{out}\n{trace}"
            );
            assert!(
                out.contains(&format!("vendor=0x8086 pci=0x{pci}")),
                "{out}\n{trace}"
            );
            assert_eq!(
                trace.matches("NNM RESIDENT batch=").count(),
                if compile { 1 } else { 2 },
                "{trace}"
            );
            if compile {
                assert!(out.contains("PASS Intel pipeline compilation only"));
            } else {
                assert!(
                    !out.contains("PASS")
                        && trace.contains("vkQueueSubmit")
                        && trace.contains("returned -4"),
                    "{out}\n{trace}"
                );
                std::println!(
                    "PCI {pci} {}",
                    trace
                        .lines()
                        .filter(|x| x.starts_with("NNM RESIDENT"))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
    }
}
