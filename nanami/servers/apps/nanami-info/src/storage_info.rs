use core::fmt::Write;
use nanami_client::{registry, vfs};
use nanami_runtime::{ipc, RequestError, Word};

const SLOT_VFS_SERVICE: Word = 23;
const SHARED_BYTES: Word = 0x1000;

pub fn write(text: &mut impl Write) -> Result<(), RequestError> {
    registry::connect_vfs_service(SLOT_VFS_SERVICE)?;
    let port = ipc::process_slot_descriptor(SLOT_VFS_SERVICE);
    let (address, bytes) = vfs::vfs_attach_shared_memory(port, SHARED_BYTES)?;
    if address == 0 || bytes < core::mem::size_of::<vfs::StorageStatus>() {
        return Err(RequestError::Protocol);
    }
    let owner = vfs::vfs_storage_status_with_owner(port)?;
    let status = unsafe { core::ptr::read_unaligned(address as *const vfs::StorageStatus) };
    let frozen = status.flags & vfs::VFS_STORAGE_FROZEN != 0;
    let failed = status.flags & vfs::VFS_STORAGE_WRITEBACK_FAILED != 0;
    let _ = writeln!(text, "Storage");
    let _ = writeln!(text, "  writes enabled: {}", !frozen && !failed);
    let _ = writeln!(text, "  frozen: {}", frozen);
    let _ = writeln!(text, "  dirty blocks retained: {}", status.dirty_blocks);
    if failed {
        let operation = match status.operation {
            vfs::VFS_STORAGE_WRITE_DATA => "data WRITE",
            vfs::VFS_STORAGE_FLUSH_DATA => "data FLUSH",
            vfs::VFS_STORAGE_WRITE_METADATA => "metadata WRITE",
            vfs::VFS_STORAGE_FLUSH_METADATA => "metadata FLUSH",
            _ => "unknown",
        };
        let _ = writeln!(text, "  first writeback failure: {}", operation);
        let _ = writeln!(text, "  status: {:#x}", status.status);
        if status.blocks != 0 {
            let _ = writeln!(
                text,
                "  filesystem block: {} count={}",
                status.block, status.blocks
            );
        }
        if owner != 0 {
            let _ = writeln!(text, "  failed overwrite inode: {}", owner);
        }
        let reported = status.flags & vfs::VFS_STORAGE_SYNC_ERROR_REPORTED != 0;
        let _ = writeln!(text, "  sync error reply prepared: {}", reported);
        let _ = writeln!(text, "  failed writes have NOT been retried");
    } else {
        let _ = writeln!(text, "  writeback failure: none");
    }
    Ok(())
}
