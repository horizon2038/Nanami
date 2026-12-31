use super::*;

pub fn observer(native: &NativeExec, timer: Word, broadwell: bool, desktop: bool) -> Word {
    let mode = if broadwell { "--render-bdw" } else { "--render" };
    let probes = if desktop { "--debian-desktop-probes" } else { "--debian-probes" };
    let pid = native.spawn("/alter/linux/bin/intel-icd-check", &[mode, probes], None);
    for _ in 0..1000 {
        if let Ok(provider) = registry::connect_service_with_pid("intel-icd-test", 29) {
            assert_eq!(provider, pid);
            return pid;
        }
        timer::timer_service_sleep_milliseconds(timer, 10).unwrap();
    }
    panic!("Intel observer did not start");
}

fn rejected_vulkan(text: &str, broadwell: bool) {
    assert!(text.lines().any(|line| line == "DEBIAN-REJECT-1"));
    let identity = if broadwell { "vendor=0x8086 pci=0x1616" } else { "vendor=0x8086 pci=0x3e91" };
    assert!(text.contains(identity));
    assert!(text.contains("Pixel 0 expected 0xff00ff00 after compute, got "));
    assert!(!text.contains("PASS triangle"));
}

fn rejected_zink(text: &str, windowed: bool) {
    assert!(text.lines().any(|line| line == "DEBIAN-GL-REJECT-1"));
    assert!(text.contains("renderer=zink") && text.contains("Venus") && text.contains("Intel"));
    // Windowed readback is vertically flipped. Pixel 0 then falls on
    // the triangle boundary and is excluded by verify_readback.
    let first = usize::from(windowed);
    assert!(text.contains(&format!("Frame 0 unexpected pixel {first} = ")));
    assert!(!text.contains("PASS Zink"));
    nanami_runtime::println!("DEBIAN-OBSERVER-REJECTED no-execution");
}

/// For qemu-smoke's disposable disk snapshot only. Build a tiny local
/// package so the install exercises apt and dpkg even without a network.
pub fn credentials(console: &Console, timer: Word) {
    let check = |command: &str| {
        console.send(format!("{command}; printf 'USER-RESULT-%s-END\\n' \"$?\"\n").as_bytes());
        let output = console.collect_until(b"-END\r\n", timer);
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("USER-RESULT-0-END"), "user command failed: {text}");
    };
    check(concat!(
        "test \"$(tty)\" = /dev/tty && test \"$(id -u)\" = 1000 && test ! -r /etc/shadow && ",
        "setpriv --no-new-privs sh -c 'test -f /usr/bin/sudo && ! sudo -kn true' && ",
        "test \"$(sudo -kn id -u)\" = 0 && test \"$(id -u)\" = 1000 && ",
        "test \"$(sudo -kn -u _apt id -u)\" = \"$(id -u _apt)\" && ",
        "test \"$(apt-config shell sandbox APT::Sandbox::User)\" = \"sandbox='_apt'\"",
    ));
    check(concat!(
        "d=$(mktemp -d) && chmod 755 \"$d\" && ",
        "mkdir -p \"$d/p/DEBIAN\" \"$d/p/usr/share/nanami-test\" && ",
        "printf 'Package: nanami-apt-smoke\\nVersion: 1\\nArchitecture: all\\n",
        "Maintainer: Nanami <test@example.invalid>\\nDescription: Local test\\n' > \"$d/p/DEBIAN/control\" && ",
        "echo installed > \"$d/p/usr/share/nanami-test/result\" && ",
        "dpkg-deb --root-owner-group -Znone -b \"$d/p\" \"$d/test.deb\"",
    ));
    check(concat!(
        "sudo apt install -y \"$d/test.deb\" && ",
        "grep -qx installed /usr/share/nanami-test/result && test ! -w /usr/share/nanami-test/result",
    ));
    check("passwd -S | grep -q '^nanami NP ' && sudo -kn passwd -S root | grep -q '^root P '");
    let password = |value: &[u8]| {
        console.expect(b"New password:", timer);
        console.send(value);
        console.expect(b"Retype new password:", timer);
        console.send(value);
        console.expect(b"PASSWORD-SET\r\n", timer);
    };
    console.send(b"passwd && printf 'PASSWORD-SET\\n'\n");
    password(b"testSession47\n");
    check("sudo -K && ! sudo -n true");
    console.send(b"sudo -k passwd root && printf 'PASSWORD-SET\\n'\n");
    console.expect(b"password for nanami:", timer);
    console.send(b"testSession47\n");
    password(b"testAdmin68\n");
    check("test \"$(id -u)\" = 1000 && test ! -r /etc/shadow && passwd -S | grep -q '^nanami P '");
    nanami_runtime::println!("DEBIAN-USER-PASS sudo=true apt=true passwd=true no-new-privs=true");
}

pub fn negative(console: &Console, timer: Word, broadwell: bool) {
    console.send(b"VN_PERF=no_fence_feedback,no_semaphore_feedback vk-check venus-intel external-abandon; printf 'DEBIAN-MAP-%d\\nEND-MAP\\n' \"$?\"\n");
    let output = console.collect_until(b"END-MAP\r\n", timer);
    let text = String::from_utf8_lossy(&output);
    nanami_runtime::println!("[debian.map] {}", text);
    assert!(text.contains("DEBIAN-MAP-0\r\n"));
    assert!(text.contains("PASS 4096-byte device-only DMA-BUF import after exporter release"));
    assert!(text.contains("PASS cross-process DMA-BUF CPU mappings and SYNC_FD queue completion"));
    assert!(text.contains("PASS abandoned pending fence reported EIO and peer queue remained usable"));
    assert_eq!(text.matches("SYNC_FD pending fences=4 binary semaphore imports=4").count(), 2);
    // The observer intentionally never writes GPU fence feedback. Query
    // the renderer's fence state so the pixel test can inspect the result.
    console.send(b"VN_PERF=no_fence_feedback,no_semaphore_feedback vk-check venus-intel future --pressure; printf 'DEBIAN-REJECT-%d\\nEND-OBSERVER\\n' \"$?\"\n");
    let output = console.collect_until(b"END-OBSERVER\r\n", timer);
    let text = String::from_utf8_lossy(&output);
    nanami_runtime::println!("[debian.observer] {}", text);
    assert!(text.contains("Observer resized three images from 1280x720 to 1920x1080 and back"));
    assert!(text.contains("Observer device OOM after "));
    assert!(text.contains("Observer bound image with 1921024 bytes after device OOM"));
    assert!(text.contains("fence pending before host signal"));
    rejected_vulkan(&text, broadwell);
    // Zink also uses timeline semaphore feedback. This no-execution
    // endpoint cannot run the command that writes the timeline value.
    console.send(b"VN_PERF=no_fence_feedback,no_semaphore_feedback gl-check venus-intel; printf 'DEBIAN-GL-REJECT-%d\\nEND-ZINK\\n' \"$?\"\n");
    let output = console.collect_until(b"END-ZINK\r\n", timer);
    let text = String::from_utf8_lossy(&output);
    nanami_runtime::println!("[debian.observer] {}", text);
    rejected_zink(&text, false);
}

pub fn render(console: &Console, timer: Word) {
    // Require real draw, compute, pixel verification and a normal client
    // exit. The host checks the new Intel engine clients separately.
    for (command, done, marker) in [
        ("vk-check venus-intel && printf 'DEBIAN-VK-OK\\n'\n", "DEBIAN-VK-OK\r\n",
         "PASS triangle+compute backend=venus-intel"),
        ("gl-check venus-intel && printf 'DEBIAN-GL-OK\\n'\n", "DEBIAN-GL-OK\r\n",
         "PASS Zink backend=venus-intel"),
        ("vk-check venus-intel future && printf 'DEBIAN-FUTURE-OK\\n'\n", "DEBIAN-FUTURE-OK\r\n",
         "PASS wait before signal points=65 final=8589934657"),
    ] {
        console.send(command.as_bytes());
        let output = console.collect_until(done.as_bytes(), timer);
        nanami_runtime::println!("[debian.gpu] {}", String::from_utf8_lossy(&output));
        assert!(output.windows(marker.len()).any(|part| part == marker.as_bytes()), "missing Intel backend");
    }
}

fn diagnostics(console: &Console, files: &files::Files) {
    if let Ok(bytes) = files.read("/alter/linux/debian/rootfs/tmp/debian-gpu.log") {
        nanami_runtime::println!("[debian.gpu] {}", String::from_utf8_lossy(&bytes));
    }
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

pub fn desktop(client: &Client, files: &files::Files, timer: Word, gpu: bool, monitor: Option<bool>) {
    let graphics = gpu || monitor.is_some();
    let console = Console::connect();
    let root = "/alter/linux/debian/rootfs/tmp/";
    if graphics {
        let _ = files.remove(&format!("{root}debian-gpu.log"));
    }
    for name in [
        "geometry",
        "ready",
        "input-ok",
        "x11-input-ok",
        "spawn-ok",
        "terminal-ok",
        "terminal-result",
    ] {
        let _ = files.remove(&format!("{root}debian-desktop-{name}"));
    }
    let native = NativeExec::connect();
    let test = monitor.map(|bdw| (observer(&native, timer, bdw, true), bdw));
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
            if files.read(&format!("{root}debian-desktop-probe-stage"))
                .is_ok_and(|bytes| bytes == b"apps-failed\n")
            {
                panic!("Xfce clients did not start or xfce4-terminal did not become active");
            }
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    assert!(
        input,
        "X11 input or Xfce application checks failed; see desktop.clients"
    );
    nanami_runtime::println!("DEBIAN-DESKTOP-APPS-READY panel=true desktop=true terminal=true thunar=true settings=true about=true active=terminal handshake=pty");
    // The active-window property can precede actual delivery of X key
    // events. Require a complete command through the terminal's PTY.
    let ready_path = format!("{root}debian-desktop-terminal-input");
    let mut ready = false;
    for _ in 0..400 {
        if files.read(&ready_path).is_ok_and(|bytes| bytes == b"ready") {
            ready = true;
            break;
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    assert!(ready, "Xfce terminal did not acknowledge keyboard input");
    nanami_runtime::println!("DEBIAN-TERMINAL-READY");
    let profile = if test.is_some() { "observer" } else if gpu { "gpu" } else { "desktop" };
    let mut terminal_input = None;
    for turn in 0..1800 {
        if let Ok(bytes) = files.read(&format!("{root}debian-desktop-terminal-result")) {
            if bytes.ends_with(b"\n") {
                let result = String::from_utf8_lossy(&bytes);
                nanami_runtime::println!("[debian.terminal] {}", result);
                terminal_input = ["normal", "churn"].into_iter()
                    .find(|mode| result == format!("{profile} {mode} 0\n"));
                break;
            }
        }
        if turn % 200 == 199 {
            diagnostics(&console, files);
        }
        timer::timer_service_sleep_milliseconds(timer, 100).unwrap();
    }
    if graphics {
        let output = files.read(&format!("{root}debian-gpu.log"))
            .expect("xfce4-terminal did not produce a GPU report");
        let text = String::from_utf8_lossy(&output);
        nanami_runtime::println!("[debian.gpu] {}", text);
        let (vulkan, zink) = text.split_once("DEBIAN-EGL-BEGIN\n").expect("missing EGL check");
        let (egl, glx) = zink.split_once("DEBIAN-GLX-BEGIN\n").expect("missing GLX check");
        if let Some((_, broadwell)) = test {
            assert!(vulkan.contains("PASS cross-process DMA-BUF CPU mappings"));
            rejected_vulkan(vulkan, broadwell);
            rejected_zink(egl, true);
            rejected_zink(glx, true);
        } else {
            assert!(vulkan.contains("PASS triangle+compute backend=venus-intel"));
            for output in [egl, glx] {
                assert!(output.contains("PASS Zink backend=venus-intel"));
            }
            for output in [vulkan, egl, glx] {
                assert!(output.contains("X11 window pixels checked=65280 mismatches=0 black=0"));
            }
        }
    }
    let mode = terminal_input.expect("xfce4-terminal command failed or did not execute");
    nanami_runtime::println!("DEBIAN-TERMINAL-INPUT-PASS {} {}", profile, mode);
    timer::timer_service_sleep_milliseconds(timer, 3000).unwrap();
    client
        .call(json!({"operation": "kill", "id": "debian-desktop-test", "signal": 9}))
        .unwrap();
    client.stopped("debian-desktop-test", timer);
    client.command("delete", "debian-desktop-test").unwrap();
    // Stopping the leader need not close its descendants' files.
    // DELETE_CONTEXT drains Xorg's and the desktop's resident clients.
    // Check the final device-wide memory count only after that step.
    if let Some((pid, _)) = test {
        native.wait(pid, timer);
    }
    assert!(client.command("state", "debian-desktop-test").is_err());
    nanami_runtime::println!(
        "DEBIAN-DESKTOP-PASS xorg=true xfwm=true keyboard=true pointer=true cleanup=true"
    );
}
