#![no_std]
#![no_main]

use nanami_client::{registry, vfs};
use nanami_runtime::{ipc, RequestError, Word};

const SLOT_VFS: Word = 23;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("STORAGE-STARTUP-FAIL {}", info);
    nanami_runtime::nanami_exit(Err(nanami_runtime::NanamiError(1)));
}

fn path(address: Word, value: &[u8]) -> Word {
    unsafe {
        core::ptr::copy_nonoverlapping(value.as_ptr(), address as *mut u8, value.len());
    }
    value.len()
}

fn main() -> nanami_runtime::NanamiResult {
    ipc::init_ipc_tls()?;
    registry::connect_vfs_service(SLOT_VFS)?;
    let port = ipc::process_slot_descriptor(SLOT_VFS);
    let (shared, bytes) = vfs::vfs_attach_shared_memory(port, 0x4000)?;
    assert!(shared != 0 && bytes >= 0x1000);
    let mode = nanami_runtime::process_arg(1);
    let before = mode == Some(b"--before");
    let periodic = mode == Some(b"--periodic");
    let fault = before || periodic || mode == Some(b"--fault");

    let first = b"/storage-probe-a";
    let second = b"/storage-probe-b";
    let child = b"/storage-probe-a/child";
    let moved = b"/storage-probe-b/moved";
    vfs::vfs_mkdir(port, 0, path(shared, first))?;
    if fault {
        let (file, _, _, _) = vfs::vfs_open_compound(
            port,
            0,
            path(shared, b"/storage-probe-data"),
            vfs::VFS_OPEN_CREATE,
        )?;
        unsafe {
            core::ptr::write_bytes((shared + 512) as *mut u8, 0x5a, 512);
        }
        assert_eq!(vfs::vfs_write(port, file, 0, 512, 512)?, 512);
        vfs::vfs_close(port, file)?;
        if periodic {
            // Observe the background failure before an explicit sync can
            // initiate a write of its own.
            registry::connect_timer_service(26)?;
            let timer = ipc::process_slot_descriptor(26);
            let mut failed = false;
            for _ in 0..100 {
                nanami_client::timer::timer_service_sleep_milliseconds(timer, 100)?;
                vfs::vfs_storage_status(port)?;
                let report = unsafe { (shared as *const vfs::StorageStatus).read_unaligned() };
                if report.flags & vfs::VFS_STORAGE_WRITEBACK_FAILED != 0 {
                    failed = true;
                    break;
                }
            }
            assert!(failed, "periodic writeback error missing before sync");
            let file = vfs::vfs_open(port, 0, path(shared, b"/storage-probe-data"))?;
            assert_eq!(vfs::vfs_read(port, file, 0, 512, 512)?, 512);
            let cached = unsafe { core::slice::from_raw_parts((shared + 512) as *const u8, 512) };
            assert!(cached.iter().all(|byte| *byte == 0x5a));
            vfs::vfs_close(port, file)?;
            nanami_runtime::println!("STORAGE-PERIODIC-PASS cached=512");
        }
        assert!(
            vfs::vfs_sync(port).is_err(),
            "injected I/O failure was not observed"
        );
    } else {
        vfs::vfs_mkdir(port, 0, path(shared, second))?;
        vfs::vfs_mkdir(port, 0, path(shared, child))?;
        let old_len = path(shared, child);
        let new_len = path(shared + 128, moved);
        vfs::vfs_rename(port, 0, old_len, 128, new_len)?;
        for name in [moved.as_slice(), first.as_slice(), second.as_slice()] {
            vfs::vfs_remove(port, 0, path(shared, name))?;
        }
        vfs::vfs_mkdir(port, 0, path(shared, b"/storage-probe-retained"))?;
        let (file, _, _, _) = vfs::vfs_open_compound(
            port,
            0,
            path(shared, b"/storage-probe-deleted"),
            vfs::VFS_OPEN_CREATE,
        )?;
        vfs::vfs_close(port, file)?;
        vfs::vfs_remove(port, 0, path(shared, b"/storage-probe-deleted"))?;
        vfs::vfs_sync(port)?;
    }

    let opened = vfs::vfs_open_compound(port, 0, path(shared, b"/www/index.html"), 0);
    if before {
        assert!(matches!(
            opened,
            Err(RequestError::Status(nanami_runtime::OS_RESPONSE_FATAL))
        ));
        let handle = vfs::vfs_open(port, 0, path(shared, b"/www/index.html"))?;
        assert!(vfs::vfs_read(port, handle, 0, 512, 512)? > 0);
        vfs::vfs_close(port, handle)?;
        nanami_runtime::println!("STORAGE-BEFORE-PASS legacy-read=true compound-status=5");
        return Ok(());
    }
    let (handle, _, size, _) = opened?;
    assert!(size > 0 && vfs::vfs_read(port, handle, 0, size.min(512), 512)? > 0);
    vfs::vfs_close(port, handle)?;

    vfs::vfs_storage_status(port)?;
    let report = unsafe { (shared as *const vfs::StorageStatus).read_unaligned() };
    assert_eq!(report.flags & vfs::VFS_STORAGE_WRITEBACK_FAILED != 0, fault);
    if fault {
        assert!(matches!(
            report.operation,
            vfs::VFS_STORAGE_WRITE_DATA
                | vfs::VFS_STORAGE_FLUSH_DATA
                | vfs::VFS_STORAGE_WRITE_METADATA
                | vfs::VFS_STORAGE_FLUSH_METADATA
        ));
        assert_ne!(report.dirty_blocks, 0);
        assert!(vfs::vfs_mkdir(port, 0, path(shared, second)).is_err());
        vfs::vfs_storage_status(port)?;
        let again = unsafe { (shared as *const vfs::StorageStatus).read_unaligned() };
        assert_eq!(
            report, again,
            "diagnostic or rejected mutation changed the latched error"
        );
    } else {
        assert_eq!(report.dirty_blocks, 0);
    }
    nanami_runtime::println!(
        "STORAGE-STARTUP-PASS fault={} operation={} status={} readonly=true writes-disabled={}",
        fault,
        report.operation,
        report.status,
        fault
    );
    Ok(())
}

nanami_runtime::nanami_entry!(main);
