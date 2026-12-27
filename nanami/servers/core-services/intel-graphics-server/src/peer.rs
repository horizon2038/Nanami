//! Separate, opt-in userland client of the negative-control renderer.
#![no_std]
#![no_main]
use nanami_runtime::{self as rt, RequestError};
use nanami_venus::probe::{nn_venus_probe, Report};

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    rt::println!("[intel.peer] panic {}", info);
    rt::nanami_exit(Err(RequestError::Protocol.into()))
}

fn check() -> Result<(), RequestError> {
    nanami_client::registry::connect_timer_service(24)?;
    let mut report = Report::default();
    let mut stage = 0;
    let timer = rt::ipc::process_slot_descriptor(24);
    // SAFETY: this dedicated test service is registered by the parent
    // before spawn. No application or driver selection uses its name.
    unsafe {
        nanami_venus::with_service("intel-icd-test", 25, timer, |connection, resource, _| {
            stage = nn_venus_probe(connection, resource, &mut report);
            i32::from(stage != 30)
        })?;
    }
    if stage != 30
        || report.vendor != 0x8086
        || report.device != 0x3e91
        || report.kind != 1
        || report.verified != 0
        || report.frames != 0
    {
        return Err(RequestError::Protocol);
    }
    rt::println!(
        "[intel.peer] PASS Venus rejected missing fill vendor={:#x} device={:#x} stage={}",
        report.vendor,
        report.device,
        stage
    );
    Ok(())
}

fn main() -> rt::NanamiResult {
    check().map_err(|e| {
        rt::println!("[intel.peer] failed {}", e);
        e.into()
    })
}
rt::nanami_entry!(main);
