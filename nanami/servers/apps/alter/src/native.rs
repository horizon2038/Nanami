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
    blends: u32,
    pixels: u32,
    blend_ns: u64,
    info: nanami_venus::device::DeviceInfo,
    plane_ns: [u64; 2],
    plane_pixels: u64,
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
        blends: 0,
        pixels: 0,
        blend_ns: 0,
        info: Default::default(),
        plane_ns: [0; 2],
        plane_pixels: 0,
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
    if surface.commits() != report.presented as Word || surface.commits() == 0 {
        return Err(RequestError::Protocol);
    }
    rt::println!("[native.venus] Honoka image commits={}", surface.commits());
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
        "[native.venus] blends={} pixels={} blend-ns={}",
        report.blends,
        report.pixels,
        report.blend_ns
    );
    rt::println!(
        "[native.venus] plane-pixels={} copy-ns={} mapped-ns={}",
        report.plane_pixels,
        report.plane_ns[0],
        report.plane_ns[1]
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
    rt::println!("[native.venus] Vulkan {}", report.info);
    rt::println!("[native.venus] PASS renderer={} version={:#x} api={:#x} vendor={:#x} device={:#x} type={} name={}",
        pid,report.version,report.api,report.vendor,report.device,report.kind,name);
    Ok(())
}

pub(super) fn webgpu_probe(launcher: &AlterClient, pid: Word) -> Result<(), RequestError> {
    use nanami_client::uapi::alter::webgpu::SOFTWARE;
    use nanami_venus::webgpu::{self, Draw};

    const SIDE: Word = 256;
    const WGSL: &str = include_str!("../../../../../tests/graphics/webgpu/src/triangle.wgsl");
    const RED: [f32; 4] = [1., 0., 0., 1.];
    const BLUE: [f32; 4] = [0., 0., 1., 1.];
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let control = nanami_venus::Launcher {
        port: launcher.port,
        shm: launcher.shm,
        shm_size: launcher.shm_size,
    };
    let mut total = 0u64;
    let mut checked = 0;
    let clock = || {
        let (ticks, hz) = timer::timer_service_monotonic_ticks(timer)?;
        if hz == 0 {
            return Err(RequestError::Protocol);
        }
        Ok(((ticks as u128 * 1_000_000_000) / hz as u128) as u64)
    };
    // The launcher dedicates its control mapping to this new worker
    // until completion, exactly as for the native Venus client above.
    let surface = unsafe {
        webgpu::with_worker(&control, pid, timer, 30_000, |client| {
            let info = client.adapter()?;
            if info.kind != SOFTWARE
                || !info.driver.starts_with(b"llvmpipe\0")
                || !info.name.starts_with(b"llvmpipe")
                || info.vendor != 0x10005
            {
                return Err(RequestError::Protocol);
            }
            rt::println!(
                "[native.webgpu] driver=llvmpipe type=CPU vendor={:#x} device={:#x}",
                info.vendor,
                info.device
            );
            client.create_target(SIDE as u32, SIDE as u32, WGSL, true)?;
            let draw = |clear, workgroups| Draw {
                clear,
                vertices: 3,
                instances: 1,
                workgroups,
            };
            for frame in 0..64 {
                let (color, background) = if frame % 2 == 0 {
                    (RED, 0xffff0000)
                } else {
                    (BLUE, 0xff0000ff)
                };
                let start = clock()?;
                client.draw(draw(color, Some([(SIDE * SIDE / 64) as u32, 1, 1])))?;
                total += clock()?.checked_sub(start).ok_or(RequestError::Protocol)?;
                for y in 0..SIDE {
                    for x in 0..SIDE {
                        let value = client.pixel(x, y).ok_or(RequestError::Protocol)?
                            ^ (y * SIDE + x) as u32;
                        let green = 0xff00ff00;
                        if x + y == SIDE - 1 {
                            if value != background && value != green {
                                return Err(RequestError::Protocol);
                            }
                            continue;
                        }
                        let expected = if x + y < SIDE - 1 { green } else { background };
                        if value != expected {
                            rt::println!(
                                "[native.webgpu] frame={} x={} y={} value={:#x}",
                                frame,
                                x,
                                y,
                                value
                            );
                            return Err(RequestError::Protocol);
                        }
                        checked += 1;
                    }
                }
            }
            client.draw(draw(RED, None))?;
            client.present()
        })
    }?;
    let mut surface = surface.ok_or(RequestError::Protocol)?;
    if surface.commits() != 1 {
        return Err(RequestError::Protocol);
    }
    rt::println!("[native.webgpu] Honoka image commits={}", surface.commits());
    rt::println!("[native.webgpu] window ready");
    timer::timer_service_sleep_on_notification_milliseconds(timer, 1500, wire::NOTIFICATION_SLOT)?;
    surface.close()?;
    rt::println!(
        "[native.webgpu] PASS renderer={} frames=64 checked={} render-ns={}",
        pid,
        checked,
        total
    );
    Ok(())
}
