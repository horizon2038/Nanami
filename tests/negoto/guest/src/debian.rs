use super::*;

fn diagnostics(console: &Console, files: &files::Files) {
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-allocation.log") {
        nanami_runtime::println!("[debian.allocation] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-tools.log") {
        nanami_runtime::println!("[debian.tools] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-install.log") {
        nanami_runtime::println!("[debian.install] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-ldconfig.log") {
        nanami_runtime::println!("[debian.ldconfig] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-install-tty.log") {
        nanami_runtime::println!("[debian.install.tty] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-desktop-probe-stage") {
        nanami_runtime::println!("[debian.probe] {}", String::from_utf8_lossy(&bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-thunar.log") {
        nanami_runtime::println!("[debian.thunar] {}", String::from_utf8_lossy(&bytes));
    }
    let count = terminal::terminal_read_output(console.port, console.id, 0, console.bytes).unwrap();
    if count != 0 {
        let bytes = unsafe { core::slice::from_raw_parts(console.shm as *const u8, count) };
        nanami_runtime::println!("[debian.desktop] {}", String::from_utf8_lossy(bytes));
    }
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/Xorg.0.log") {
        nanami_runtime::println!("[debian.xorg] {}", String::from_utf8_lossy(&bytes));
    }
}

pub fn desktop(client: &Client, files: &files::Files, timer: Word) {
    let console = Console::connect();
    let root = "/alter/linux/debian/rootfs/tmp/";
    for name in [
        "geometry",
        "ready",
        "input-ok",
        "x11-input-ok",
        "spawn-ok",
        "terminal-ok",
        "terminal-input-ok",
    ] {
        let _ = files.remove(&format!("{root}debian-desktop-{name}"));
    }
    let native = NativeExec::connect();
    let pid = native.spawn_cli(
        &[
            "create",
            "--bundle",
            "/alter/linux/debian-desktop",
            "--resolution",
            "1280x720",
            "debian-desktop-test",
        ],
        Some(console.id),
    );
    native.wait(pid, timer);
    client.command("start", "debian-desktop-test").unwrap();
    let mut ready = None;
    for turn in 0..1800 {
        if turn % 10 == 0 {
            if let Ok(stage) = files.read(&format!("{root}debian-desktop-probe-stage")) {
                if stage.ends_with(b"-failed\n") {
                    diagnostics(&console, files);
                    panic!("Debian probe failed: {}", String::from_utf8_lossy(&stage));
                }
            }
        }
        if let Ok(bytes) = files.read(&format!("{root}debian-desktop-ready")) {
            assert_eq!(bytes.len(), 8);
            ready = Some((
                u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                u32::from_le_bytes(bytes[4..].try_into().unwrap()),
            ));
            break;
        }
        if turn % 200 == 199 {
            diagnostics(&console, files);
            let state = client.command("state", "debian-desktop-test").unwrap();
            assert_ne!(state["status"], "stopped", "desktop exited: {state}");
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    let (x, y) = ready.expect("Xfwm/X11 desktop did not become ready");
    diagnostics(&console, files);
    let geometry = files
        .read(&format!("{root}debian-desktop-geometry"))
        .unwrap();
    assert_eq!(geometry.len(), 8);
    let width = u32::from_le_bytes(geometry[..4].try_into().unwrap());
    let height = u32::from_le_bytes(geometry[4..].try_into().unwrap());
    assert_eq!(
        (width, height),
        (1280, 720),
        "CLI resolution did not reach Xorg"
    );
    nanami_runtime::println!(
        "DEBIAN-DESKTOP-READY x={} y={} width={} height={}",
        x,
        y,
        width,
        height
    );
    let mut input = false;
    let mut x11_input = false;
    for turn in 0..1800 {
        if !x11_input && files.read(&format!("{root}debian-desktop-x11-input-ok"))
            .is_ok_and(|bytes| bytes == b"ok\n")
        {
            x11_input = true;
            nanami_runtime::println!("DEBIAN-X11-INPUT-PASS");
        }
        if files
            .read(&format!("{root}debian-desktop-input-ok"))
            .is_ok_and(|bytes| bytes == b"ok\n")
        {
            input = true;
            break;
        }
        if turn % 100 == 99 {
            diagnostics(&console, files);
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    assert!(
        input,
        "X11 input or Xfce application checks failed; see desktop.clients"
    );
    nanami_runtime::println!("DEBIAN-DESKTOP-APPS-READY panel=true desktop=true terminal=true thunar=true settings=true about=true");
    let mut terminal_input = false;
    for turn in 0..1800 {
        if files
            .read(&format!("{root}debian-desktop-terminal-input-ok"))
            .is_ok_and(|bytes| bytes == b"terminal-input-ok\n")
        {
            terminal_input = true;
            break;
        }
        if turn % 200 == 199 {
            diagnostics(&console, files);
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    assert!(
        terminal_input,
        "typed command did not execute in xfce4-terminal"
    );
    nanami_runtime::println!("DEBIAN-TERMINAL-INPUT-PASS");
    timer::timer_service_sleep_milliseconds(timer, 3000).unwrap();
    client
        .call(json!({"operation": "kill", "id": "debian-desktop-test", "signal": 9}))
        .unwrap();
    client.stopped("debian-desktop-test", timer);
    client.command("delete", "debian-desktop-test").unwrap();
    assert!(client.command("state", "debian-desktop-test").is_err());
    nanami_runtime::println!(
        "DEBIAN-DESKTOP-PASS xorg=true xfwm=true keyboard=true pointer=true cleanup=true"
    );
}
