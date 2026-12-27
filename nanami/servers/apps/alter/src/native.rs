//! Optional native Venus workload used by the graphics smoke test.
use super::{connect_timer_service, AlterClient};
use nanami_client::{timer, uapi::alter::venus as wire};
use nanami_runtime::{self as rt, RequestError, Word};

use nanami_venus::probe::{nn_venus_probe, Report};

pub(super) fn probe(worker: Option<(&AlterClient, Word)>, terminal: &mut super::TerminalClient) -> Result<(), RequestError> {
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let slot = wire::NOTIFICATION_SLOT;
    let mut report = Report::default();
    let mut local = Ok(None);
    let (pid, surface) = unsafe {
        let mut probe = |transport, resource| nn_venus_probe(transport, resource, &mut report);
        if let Some((launcher, pid)) = worker {
            let control = nanami_venus::Launcher {
                port: launcher.port,
                shm: launcher.shm,
                shm_size: launcher.shm_size,
            };
            (
                pid,
                nanami_venus::with_worker(&control, pid, timer, 30_000, probe)?,
            )
        } else {
            nanami_venus::with_driver(
                super::SLOT_ALTER_SERVICE,
                timer,
                |transport, resource, session| {
                    let stage = probe(transport, resource);
                    if stage == 0 {
                        local = session.local_usage();
                    }
                    stage
                },
            )?
        }
    };
    // Keep the test window visible for the independent display capture.
    let mut surface = surface.ok_or(RequestError::Protocol)?;
    if surface.commits() != report.presented as Word || surface.commits() == 0 {
        return Err(RequestError::Protocol);
    }
    rt::println!("[native.venus] Honoka image commits={}", surface.commits());
    rt::println!("[native.venus] window ready");
    timer::timer_service_sleep_on_notification_milliseconds(timer, 1500, slot)?;
    surface.close()?;
    let local = local?;
    if let Some((status, usage)) = local {
        if u32::from(status.vendor) != report.vendor || u32::from(status.device) != report.device
            || !matches!(report.kind, 1 | 2) || report.checked == 0 || usage.completed == 0
        {
            rt::println!("[native.venus] local device or batch evidence missing");
            return Err(RequestError::Protocol);
        }
        rt::println!("[native.venus] local batches={} samples={} engine-ns={}",
            usage.completed, usage.samples, usage.engine_ns);
    }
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
    if terminal.connected {
        use core::fmt::Write;
        let route = if worker.is_some() { "Linux worker" } else { "GPU service" };
        let kind = match report.kind {
            1 => "integrated GPU",
            2 => "discrete GPU",
            3 => "virtual GPU",
            4 => "CPU",
            _ => "other",
        };
        let _ = writeln!(terminal, "Vulkan PASS via {} ({})", route, kind);
        let _ = writeln!(terminal, "Device {:04x}:{:04x}  Vulkan driver ID {}", report.vendor, report.device, report.info.driver_id);
        let _ = writeln!(terminal, "{} frames, {} verified pixels, {} presentations",
            report.frames, report.checked, report.presented);
        if let Some((_, usage)) = local {
            let _ = writeln!(terminal, "Local GPU batches completed {}", usage.completed);
            if usage.samples != 0 {
                let _ = writeln!(terminal, "GPU engine {} ns over {} timed batches",
                    usage.engine_ns, usage.samples);
            }
        } else if worker.is_none() {
            let _ = writeln!(terminal, "Forwarded via Venus, host execution unverified");
        }
    }
    Ok(())
}

pub(super) fn webgpu_probe(launcher: &AlterClient, pid: Word, service: bool) -> Result<(), RequestError> {
    use nanami_client::uapi::alter::webgpu::{DISCRETE, INTEGRATED, SOFTWARE};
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
            let (driver, kind) = if service {
                if !info.driver.starts_with(b"venus\0") || info.vendor == 0 || info.device == 0 {
                    return Err(RequestError::Protocol);
                }
                ("venus", match info.kind {
                    INTEGRATED => "integrated",
                    DISCRETE => "discrete",
                    _ => return Err(RequestError::Protocol),
                })
            } else {
                if info.kind != SOFTWARE || !info.driver.starts_with(b"llvmpipe\0")
                    || !info.name.starts_with(b"llvmpipe") || info.vendor != 0x10005
                {
                    return Err(RequestError::Protocol);
                }
                ("llvmpipe", "CPU")
            };
            rt::println!(
                "[native.webgpu] driver={} type={} vendor={:#x} device={:#x}",
                driver, kind, info.vendor, info.device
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
            if option_env!("NANAMI_WGPU_PROFILE") == Some("1") {
                let [frames, encode, submit, wait, copy, unmap, complete] = client.profile()?;
                rt::println!(
                    "[wgpu.profile] frames={} encode-ns={} submit-ns={} wait-ns={} copy-ns={} unmap-ns={} complete-ns={}",
                    frames, encode, submit, wait, copy, unmap, complete
                );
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
