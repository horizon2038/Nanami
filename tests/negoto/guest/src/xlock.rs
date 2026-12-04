//! Start from an old on-disk X lock, then restart after forcibly stopping X.
use super::*;

pub(super) fn run(client: &Client, files: &files::Files, clock: Word) {
    let console = Console::connect();
    let marker = "/alter/linux/tinycore/rootfs/tmp/desktop-ready";
    for cycle in 0..2 {
        if files.stat(marker).is_ok() {
            files.remove(marker).unwrap();
        }
        client
            .call(json!({"operation": "create", "id": "xlock",
            "bundle": "/alter/linux/tinycore-desktop", "terminal": console.id}))
            .unwrap();
        for state in ["created", "running", "stopped"] {
            assert_eq!(client.command("state", "xlock").unwrap()["status"], state);
            let duplicate = client.call(json!({"operation": "create", "id": "duplicate",
                "bundle": "/alter/linux/tinycore-desktop", "terminal": console.id}));
            assert!(duplicate
                .is_err_and(|error| error.contains("graphics context already owns this rootfs")));
            assert!(client.command("state", "duplicate").is_err());
            if state == "created" {
                client.command("start", "xlock").unwrap();
                let mut ready = false;
                for _ in 0..600 {
                    if files.stat(marker).is_ok() {
                        ready = true;
                        break;
                    }
                    timer::timer_service_sleep_milliseconds(clock, 100).unwrap();
                }
                assert!(ready, "X11 client did not become ready, cycle={cycle}");
            } else if state == "running" {
                client
                    .call(json!({"operation": "kill", "id": "xlock", "signal": 9}))
                    .unwrap();
                client.stopped("xlock", clock);
            }
        }
        client.command("delete", "xlock").unwrap();
        nanami_runtime::println!("NEGOTO-XLOCK-CYCLE-PASS cycle={}", cycle);
    }
    registry::connect_vfs_service(25).unwrap();
    nanami_client::vfs::vfs_sync(ipc::process_slot_descriptor(25)).unwrap();
    nanami_runtime::println!("NEGOTO-XLOCK-PASS stale-lock=true restart=true exclusive-root=true");
}
