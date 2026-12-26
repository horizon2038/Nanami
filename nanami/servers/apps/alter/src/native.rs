//! Optional native Venus workload used by the graphics smoke test.
use super::{connect_timer_service, AlterClient};
use nanami_client::{timer, uapi::alter::venus as wire};
use nanami_runtime::{self as rt, RequestError, Word};

#[repr(C)]
struct Report {
    version: u32,
    api: u32,
    vendor: u32,
    device: u32,
    kind: u32,
    name: [u8; 256],
    samples: u32,
    single_ns: u64,
    batched_ns: u64,
    family: u32,
    verified: u32,
    map_ns: u64,
    submit_ns: u64,
    frames: u32,
    checked: u32,
    render_ns: u64,
    presented: u32,
    images: u32,
    present_ns: u64,
}

extern "C" {
    fn nn_venus_probe(
        connection: *mut core::ffi::c_void,
        resource: u32,
        report: *mut Report,
    ) -> i32;
}

pub(super) fn probe(launcher: &AlterClient, pid: Word) -> Result<(), RequestError> {
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let slot = wire::NOTIFICATION_SLOT;
    let mut report = Report {
        version: 0,
        api: 0,
        vendor: 0,
        device: 0,
        kind: 0,
        name: [0; 256],
        samples: 0,
        single_ns: 0,
        batched_ns: 0,
        family: 0,
        verified: 0,
        map_ns: 0,
        submit_ns: 0,
        frames: 0,
        checked: 0,
        render_ns: 0,
        presented: 0,
        images: 0,
        present_ns: 0,
    };
    let control = nanami_venus::Launcher {
        port: launcher.port,
        shm: launcher.shm,
        shm_size: launcher.shm_size,
    };
    // SPAWN_LINUX consumed this control block. The application does not
    // reuse it until the synchronous codec and renderer have both exited.
    let surface = unsafe {
        nanami_venus::with_worker(&control, pid, timer, 30_000, |transport, resource| {
            nn_venus_probe(transport, resource, &mut report)
        })
    }?;
    // Keep the test window visible for the independent display capture.
    let mut surface = surface.ok_or(RequestError::Protocol)?;
    rt::println!("[native.venus] window ready");
    timer::timer_service_sleep_on_notification_milliseconds(timer, 1500, slot)?;
    surface.close()?;
    let end = report
        .name
        .iter()
        .position(|&b| b == 0)
        .ok_or(RequestError::Protocol)?;
    let name = core::str::from_utf8(&report.name[..end]).map_err(|_| RequestError::Protocol)?;
    rt::println!(
        "[native.venus] properties={} single-ns={} batch4-ns={}",
        report.samples,
        report.single_ns,
        report.batched_ns
    );
    rt::println!(
        "[native.venus] family={} verified={} map-ns={} submit-wait-ns={}",
        report.family,
        report.verified,
        report.map_ns,
        report.submit_ns
    );
    rt::println!(
        "[native.venus] frames={} checked={} render-ns={}",
        report.frames,
        report.checked,
        report.render_ns
    );
    rt::println!(
        "[native.venus] images={} presented={} present-ns={}",
        report.images,
        report.presented,
        report.present_ns
    );
    rt::println!("[native.venus] PASS renderer={} version={:#x} api={:#x} vendor={:#x} device={:#x} type={} name={}",
        pid,report.version,report.api,report.vendor,report.device,report.kind,name);
    Ok(())
}
