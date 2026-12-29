//! Negative test in a real Nanami userspace. Compile shaders, bind the
//! private VM and claim retirement without executing any GPU commands.
//! This must be detected by the same checker used for the actual hardware.
#![no_std]
#![no_main]
#![allow(dead_code)]
#[cfg(not(nanami_intel_mesa))]
compile_error!("Set NANAMI_INTEL_MESA to the native archive directory");
extern crate alloc;
#[path = "x86_64/cache.rs"]
mod cache;
mod exec;
mod gen9;
#[path = "mesa/linked.rs"]
mod linked;
mod mesa;
mod ppgtt;
mod renderer;
mod softpin;
mod topology;

use core::cell::Cell;
use nanami_runtime::{self as rt, RequestError, Word};
const TIMER_SLOT: Word = 24;
const EXEC_SLOT: Word = 25;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    rt::println!("[intel.check] panic {}", info);
    retain_scanout()
}

fn retain_scanout() -> ! {
    rt::nanami_exit(Err(RequestError::Protocol.into()))
}

struct Observer<'a> {
    tables: ppgtt::PageTables,
    count: &'a Cell<Word>,
}

impl exec::Engine for Observer<'_> {
    fn tables(&mut self) -> &mut ppgtt::PageTables {
        &mut self.tables
    }

    fn post(&mut self, batch: Word, _owner: &alloc::rc::Rc<()>) -> exec::Retirement {
        self.count.set(self.count.get() + 1);
        rt::println!(
            "[intel.check] observed batch={} address={:#x}",
            self.count.get(),
            batch
        );
        exec::Retirement::Retired
    }
}

struct TestFuses(bool);
impl gen9::Registers for TestFuses {
    fn read(&self, offset: Word) -> u32 {
        match offset {
            0x9120 if self.0 => 1 << 25,
            0x9120 => 1 << 25 | 8 << 20,
            0x9134 => 0x00800001,
            0x9138 | 0x913c if self.0 => 0,
            // Gen9 CTC_MODE selects the 24 MHz crystal divided by two.
            0xa26c if !self.0 => 2 << 1,
            _ => unreachable!("unmodelled observer register {:#x}", offset),
        }
    }
    fn write(&mut self, _: Word, _: u32) {
        unreachable!()
    }
    fn pte(&self, _: Word) -> u64 {
        unreachable!()
    }
    fn write_pte(&mut self, _: Word, _: u64) {
        unreachable!()
    }
}

fn launch_peer() -> Result<Word, RequestError> {
    const PATH: &[u8] = b"/bin/intel-icd-peer";
    nanami_client::registry::register_service("intel-icd-test")?;
    nanami_client::registry::connect_exec_service(EXEC_SLOT)?;
    let exec = rt::ipc::process_slot_descriptor(EXEC_SLOT);
    let (local, bytes) = nanami_client::exec::exec_attach_shared_memory(exec, 4096)?;
    if local == 0 || bytes < PATH.len() {
        return Err(RequestError::Protocol);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(PATH.as_ptr(), local as *mut u8, PATH.len());
    }
    nanami_client::exec::exec_spawn_path(exec, 0, PATH.len(), 16)
}

fn reap_peer(client: Word) -> Result<(), RequestError> {
    use nanami_client::{exec, timer};
    let port = rt::ipc::process_slot_descriptor(EXEC_SLOT);
    for _ in 0..1000 {
        let (exited, status) = exec::exec_process_status(port, client)?;
        if exited {
            exec::exec_process_reap(port, client)?;
            return if status == 0 {
                Ok(())
            } else {
                Err(RequestError::Protocol)
            };
        }
        timer::timer_service_sleep_milliseconds(linked::timer(), 1)?;
    }
    Err(RequestError::Transport)
}

fn observe_venus(
    vm: &mut mesa::Resident<impl exec::Engine>,
    driver: linked::Driver<'_>,
) -> Result<(), RequestError> {
    use nanami_uapi::gpu::venus as api;
    let mut server = renderer::server(driver)?;
    let mut device = renderer::Device { vm, driver };
    let client = launch_peer()?;
    let port = rt::ipc::process_slot_descriptor(nanami_client::registry::SERVICE_PORT_SLOT);
    let mut exported = false;
    loop {
        let m = rt::ipc::service_receive(port)?;
        if m.identifier != client || m.code != api::REQUEST {
            rt::ipc::service_reply(port, rt::OS_RESPONSE_PERMISSION_DENIED, 0, 0)?;
            continue;
        }
        match server.request(&mut device, m.identifier, [m.arg0, m.arg1, m.arg2, m.arg3]) {
            Ok((a, b)) => {
                rt::ipc::service_reply(port, rt::OS_RESPONSE_OK, a, b)?;
                if m.arg0 == api::EXPORT {
                    exported = true;
                }
                if m.arg0 == api::CLOSE {
                    break;
                }
            }
            Err(error) => {
                rt::println!(
                    "[intel.check] Venus op={:#x} value={} bytes={} failed {}",
                    m.arg0,
                    m.arg2,
                    m.arg3,
                    error
                );
                rt::ipc::service_reply(port, rt::OS_RESPONSE_FATAL, 0, 0)?;
                return Err(error);
            }
        }
    }
    reap_peer(client)?;
    if !exported || !server.idle() || !device.vm.drained() {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

// Accept a single Linux graphics supervisor using the real multi-blob
// adapter. This test binary is absent from normal images. The endpoint
// cannot register under the production GPU service name.
fn observe_linux(
    vm: &mut mesa::Resident<impl exec::Engine>,
    driver: linked::Driver<'_>,
    batches: &Cell<Word>,
) -> Result<usize, RequestError> {
    use nanami_uapi::gpu::venus::{self, render as api};
    let mut server = renderer::server(driver)?;
    let mut device = renderer::Device { vm, driver };
    nanami_client::registry::register_service("intel-icd-test")?;
    let port = rt::ipc::process_slot_descriptor(nanami_client::registry::SERVICE_PORT_SLOT);
    let mut supervisor = None;
    let mut memory = false;
    let mut submitted = false;
    // Exercise the same notification path as the hardware service. A
    // coalesced wake can arrive after an IPC has drained the queue.
    server.enable_ring_notifications();
    let mut queued = 0usize;
    let mut wakes = 0usize;
    // PRIME has two producers. Count them as one check, followed by
    // Vulkan, EGL and, on the desktop, GLX.
    let (checks, desktop) = match rt::process_arg(2) {
        Some(b"--debian-probes") => (3, false),
        Some(b"--debian-desktop-probes") => (4, true),
        _ => (1, false),
    };
    let mut foreground = alloc::collections::BTreeSet::new();
    let mut pending_memory = alloc::collections::BTreeSet::new();
    let mut drained = 0;
    let mut previous = batches.get();
    let mut attached = false;
    loop {
        use rt::ipc::ServiceEvent;
        let m = match rt::ipc::service_receive_event(port)? {
            ServiceEvent::Request(m) => m,
            ServiceEvent::Notification { identifier, .. } => {
                if identifier & api::RING_EVENT != 0 {
                    wakes += 1;
                    server.dispatch_notifications(&mut device);
                }
                continue;
            }
            ServiceEvent::Fault { .. } => return Err(RequestError::Protocol),
        };
        if m.code != venus::REQUEST || !api::accepts(m.arg0)
            || (supervisor.is_none() && m.arg0 != api::CAPS)
            || supervisor.is_some_and(|pid| pid != m.identifier)
        {
            rt::ipc::service_reply(port, rt::OS_RESPONSE_PERMISSION_DENIED, 0, 0)?;
            continue;
        }
        supervisor = Some(m.identifier);
        let args = [m.arg0, m.arg1, m.arg2, m.arg3];
        if option_env!("NANAMI_RENDER_DIAG") == Some("1") {
            rt::println!("[intel.check] Linux op={:#x} ctx={:#x} value={} size={}", m.arg0, m.arg1, m.arg2, m.arg3);
        }
        match server.request(&mut device, m.identifier, args) {
            Ok((a, b)) => {
                rt::ipc::service_reply(port, rt::OS_RESPONSE_OK, a, b)?;
                // GLX may keep renderer contexts open for the entire
                // desktop session. Track the two ends of the first
                // authenticated import, then each subsequent test client.
                // Still require *all* contexts to drain after logout.
                if m.arg0 == api::ATTACH && !attached {
                    attached = true;
                    if desktop {
                        foreground.insert(m.arg1);
                        foreground.insert(m.arg2);
                    }
                }
                if m.arg0 == api::OPEN_QUEUED {
                    queued += 1;
                }
                if desktop && attached && matches!(m.arg0, api::OPEN | api::OPEN_QUEUED) {
                    foreground.insert(a);
                }
                // A queue acknowledgement is not a grant. Count only
                // a successful collection for the original context.
                if m.arg0 == api::QUEUE_BLOB && a != 0 && m.arg2 != 0 {
                    pending_memory.insert(m.arg1);
                }
                let collected = m.arg0 == api::TAKE_BLOB && pending_memory.remove(&m.arg1);
                if !desktop || !attached || foreground.contains(&m.arg1) {
                    memory |= (m.arg0 == api::BLOB && m.arg2 != 0) || collected;
                    submitted |= m.arg0 == api::SUBMIT && m.arg3 != 0;
                }
                if m.arg0 != api::CLOSE { continue; }
                pending_memory.remove(&m.arg1);
                let idle = server.idle();
                if idle && !device.vm.drained() {
                    return Err(RequestError::Protocol);
                }
                let closed = if desktop {
                    foreground.remove(&m.arg1) && foreground.is_empty()
                } else {
                    idle && memory && submitted
                };
                if closed {
                    if !memory || !submitted || batches.get() == previous {
                        return Err(RequestError::Protocol);
                    }
                    previous = batches.get();
                    memory = false;
                    submitted = false;
                    drained += 1;
                    if checks > 1 && drained == 1 && (!attached || device.vm.imported_allocations() == 0) {
                        return Err(RequestError::Protocol);
                    }
                }
                if idle && drained == checks {
                    rt::println!("[intel.check] queued contexts={} wakes={}", queued, wakes);
                    return Ok(drained);
                }
            }
            Err(error) => {
                rt::println!("[intel.check] Linux failed op={:#x} value={} size={} {}", m.arg0, m.arg2, m.arg3, error);
                rt::ipc::service_reply(port, rt::OS_RESPONSE_FATAL, 0, 0)?;
                return Err(error);
            }
        }
    }
}

fn check() -> Result<(), RequestError> {
    use nanami_uapi::pci::Address;
    rt::println!("[intel.check] observer only, no hardware execution");
    nanami_client::registry::connect_timer_service(TIMER_SLOT)?;
    let broadwell = rt::process_arg(1) == Some(b"--render-bdw");
    let pci = if broadwell { 0x1616 } else { 0x3e91 };
    let id = topology::Identity::read(0x8086, pci, 0x030000, |offset| {
        Ok(if offset == 0 {
            u32::from(pci) << 16 | 0x8086
        } else {
            0x0300_000b
        })
    })?;
    let topology = topology::Topology::read(&TestFuses(broadwell), id.platform, id.revision)?;
    let count = Cell::new(0);
    let engine = Observer {
        tables: ppgtt::PageTables::for_render(8, id.platform)?,
        count: &count,
    };
    let budget = linked::render_budget()?;
    // Keep the headless allocation-recovery test bounded independently
    // of VM RAM. The desktop exercises the production budget unchanged.
    let budget = if rt::process_arg(2) == Some(b"--debian-probes") {
        budget.min(128 << 20)
    } else {
        budget
    };
    let mut vm = mesa::Resident::new(1, budget, engine);
    let physical = vm.physical(Address::new(0, 2, 0), id, &topology)?;
    let driver = linked::initialize(&physical)?;
    if broadwell || rt::process_arg(1) == Some(b"--render") {
        let drained = observe_linux(&mut vm, driver, &count)?;
        let memory = vm.buffer_memory().ok_or(RequestError::Protocol)?;
        rt::println!(
            "[intel.check] render memory pages live={} peak={} reserved={} budget={}",
            memory.live, memory.peak, memory.reserved, memory.budget
        );
        if count.get() < 2 || memory.live != 0 || memory.peak == 0
            || memory.peak > memory.reserved || memory.reserved > memory.budget
        {
            return Err(RequestError::Protocol);
        }
        // The X server can concurrently write a multi-line report on
        // another CPU during the first two probes. Report the measured
        // counts together after the final producer was released.
        rt::println!(
            "[intel.check] Linux VM drained batches={} no-execution imports={} releases={}",
            count.get(), vm.imported_allocations(), drained
        );
        return Ok(());
    }
    let (result, report, ns) = linked::check(&mut vm, driver)?;
    rt::println!(
        "[intel.check] status={} elapsed-ns={:?} {:?}",
        result,
        ns,
        report
    );
    if report.verified(result, id.device)
        || !vm.drained()
        || count.get() < 2
        || result != -1000011001
        || report.phase != 10
        || report.vendor != 0x8086
        || report.pci != id.device as u32
        || report.checked != 0
        || report.actual != 0x5a5a5a5a
    {
        return Err(RequestError::Protocol);
    }
    let previous = count.get();
    observe_venus(&mut vm, driver)?;
    if count.get() < previous + 2 || !vm.drained() {
        return Err(RequestError::Protocol);
    }
    rt::println!(
        "[intel.check] PASS rejected unchanged pixels batches={}",
        count.get()
    );
    Ok(())
}

fn main() -> rt::NanamiResult {
    cache::initialize();
    check().map_err(|error| {
        rt::println!("[intel.check] failed {}", error);
        error.into()
    })
}
rt::nanami_entry!(main);
