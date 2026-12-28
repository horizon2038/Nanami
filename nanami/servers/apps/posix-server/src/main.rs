#![no_std]
#![no_main]
extern crate alloc;

use nanami_client::posix::*;
use nanami_runtime::ipc::{ServiceEvent, ServiceRequest};
use nanami_runtime::{self, RequestError, Word};

mod control;
use control::*;

mod filesystem;
use filesystem::*;

mod io;
use io::*;

mod environment;
mod fd;
mod flock;
mod namespace;
mod path;
pub(crate) mod process;
mod queued_io;
mod state;
mod sync;
mod truncate;
mod mapping;

use environment::*;
use fd::*;
use process::*;
use state::*;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::print!("[posix-server] panic\n");
    loop {}
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::print!("[posix-server] bootstrap\n");
    nanami_runtime::ipc::init_ipc_tls()
        .map_err(|e| log_error("[posix-server] ipc tls init failed: ", e))?;

    let (vfs_port, vfs_provider_pid) = connect_vfs_service();
    let (vfs_shm, vfs_shm_size) =
        nanami_client::vfs::vfs_attach_shared_memory(vfs_port, VFS_SHM_BYTES)
            .map_err(|e| log_error("[posix-server] vfs shm attach failed: ", e))?;

    nanami_client::registry::register_posix_service()
        .map_err(|e| log_error("[posix-server] service register failed: ", e))?;
    nanami_runtime::print!("[posix-server] service registered: posix-service\n");

    let mut runtime = Runtime {
        vfs_port,
        vfs_provider_pid,
        vfs_features: nanami_client::vfs::vfs_features(vfs_port).unwrap_or(0),
        vfs_shm,
        vfs_shm_size,
        sessions: alloc::vec![Session::EMPTY; MAX_SESSIONS],
        open_files: alloc::vec::Vec::new(),
        next_posix_pid: 100,
        cached_owner_pid: 0,
        cached_session_index: INVALID_SESSION_INDEX,
    };

    let service_port = nanami_runtime::ipc::process_slot_descriptor(SLOT_SERVICE_PORT);
    let mut pending = ReplyAction::DropReply;
    let mut queued_io = queued_io::Endpoint::new();
    if queued_io::enabled() {
        let notification = nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
        nanami_runtime::ipc::bind_current_thread_notification(notification)?;
    }

    loop {
        let event = match pending {
            ReplyAction::Reply(status, detail0, detail1) => {
                pending = ReplyAction::DropReply;
                match nanami_runtime::ipc::service_reply_receive_event(
                    service_port,
                    status,
                    detail0,
                    detail1,
                ) {
                    Ok(e) => e,
                    Err(e) => return Err(log_error("[posix-server] reply_receive failed: ", e)),
                }
            }
            ReplyAction::DropReply => {
                match nanami_runtime::ipc::service_receive_event(service_port) {
                    Ok(e) => e,
                    Err(e) => return Err(log_error("[posix-server] receive failed: ", e)),
                }
            }
        };

        match event {
            ServiceEvent::Request(request) if request.code == POSIX_REQUEST_ATTACH_FILE_IO => {
                pending = queued_io.attach(&mut runtime, request);
            }
            ServiceEvent::Request(request) => {
                pending = if queued_io.wait_cursor(&mut runtime, request) {
                    handle_request(&mut runtime, request)
                } else {
                    ReplyAction::error(nanami_runtime::OS_RESPONSE_FATAL)
                };
            }
            ServiceEvent::Notification { identifier, .. } => {
                if identifier & nanami_client::vfs::VFS_FILE_SYNC_NOTIFICATION != 0 {
                    queued_io.complete_sync(&runtime);
                }
                if identifier & nanami_client::vfs::VFS_FILE_READ_NOTIFICATION != 0 {
                    queued_io.complete(&mut runtime, false);
                }
                if identifier & POSIX_NOTIFICATION_FILE_WORK != 0 {
                    queued_io.work(&mut runtime);
                }
            }
            ServiceEvent::Fault {
                identifier, reason, ..
            } => {
                nanami_runtime::println!(
                    "[posix-server] fault id={} reason={:#x}",
                    identifier,
                    reason
                );
            }
        }
    }
}

fn connect_vfs_service() -> (Word, Word) {
    let mut tries = 0usize;
    loop {
        match nanami_client::registry::connect_service_with_pid(
            nanami_client::registry::VFS_SERVICE, SLOT_VFS_SERVICE,
        ) {
            Ok(pid) => return (nanami_runtime::ipc::process_slot_descriptor(SLOT_VFS_SERVICE), pid),
            Err(e) => {
                if tries == 0 {
                    log_request_error("[posix-server] waiting vfs-service: ", e);
                }
                tries += 1;
                nanami_runtime::yield_now();
            }
        }
    }
}

fn handle_request(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    let reply = match request.code {
        POSIX_REQUEST_CONTROL => handle_control(runtime, request),
        POSIX_REQUEST_GETPID => match session_for_pid(runtime, request.identifier) {
            Some(index) => (
                nanami_runtime::OS_RESPONSE_OK,
                runtime.sessions[index].posix_pid,
                0,
            ),
            None => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
        },
        POSIX_REQUEST_GETCWD => handle_getcwd(runtime, request),
        POSIX_REQUEST_CHDIR => handle_chdir(runtime, request),
        POSIX_REQUEST_OPEN => handle_open(runtime, request),
        POSIX_REQUEST_CLOSE => handle_close(runtime, request),
        POSIX_REQUEST_FSYNC | POSIX_REQUEST_SYNC => sync::handle_sync(runtime, request),
        POSIX_REQUEST_SYNC_RANGE => sync::handle_sync_range(runtime, request),
        POSIX_REQUEST_FTRUNCATE => truncate::handle_ftruncate(runtime, request),
        POSIX_REQUEST_FALLOCATE => truncate::handle_fallocate(runtime, request),
        POSIX_REQUEST_MAP_READ_PAGE | POSIX_REQUEST_UNMAP_READ_PAGE
        | POSIX_REQUEST_MAP_SCRATCH_PAGE | POSIX_REQUEST_MAP_WRITE_PAGE => mapping::handle(runtime, request),
        POSIX_REQUEST_DUP => handle_dup(runtime, request),
        POSIX_REQUEST_DUP2 => handle_dup2(runtime, request),
        POSIX_REQUEST_FCNTL => handle_fcntl(runtime, request),
        POSIX_REQUEST_FLOCK => flock::handle(runtime, request),
        POSIX_REQUEST_GETENV => handle_getenv(runtime, request),
        POSIX_REQUEST_SETENV => handle_setenv(runtime, request),
        POSIX_REQUEST_UNSETENV => handle_unsetenv(runtime, request),
        POSIX_REQUEST_ENV_COUNT => handle_env_count(runtime, request),
        POSIX_REQUEST_ENV_AT => handle_env_at(runtime, request),
        POSIX_REQUEST_READ | POSIX_REQUEST_PREAD => handle_read(runtime, request),
        POSIX_REQUEST_READ_DIRECT | POSIX_REQUEST_PREAD_DIRECT | POSIX_REQUEST_PREAD_VERSIONED => {
            handle_read_direct(runtime, request)
        }
        POSIX_REQUEST_WRITE | POSIX_REQUEST_PWRITE => handle_write(runtime, request),
        POSIX_REQUEST_WRITE_DIRECT | POSIX_REQUEST_PWRITE_DIRECT => {
            handle_write_direct(runtime, request)
        }
        POSIX_REQUEST_STAT => handle_stat(runtime, request),
        POSIX_REQUEST_MKDIR => handle_mkdir(runtime, request),
        POSIX_REQUEST_CREATE_SOCKET_NODE => handle_create_socket_node(runtime, request),
        POSIX_REQUEST_PATH | POSIX_REQUEST_OPEN_ROOTED | POSIX_REQUEST_OPEN_ROOTED_GRANTED
            | POSIX_REQUEST_OPEN_ROOTED_CURSOR_GRANTED => namespace::handle(runtime, request),
        POSIX_REQUEST_FCHMOD | POSIX_REQUEST_FCHOWN | POSIX_REQUEST_FSETATTR_AS => namespace::handle_setattr(runtime, request),
        POSIX_REQUEST_UNLINK => handle_unlink(runtime, request),
        POSIX_REQUEST_LINK => handle_link(runtime, request),
        POSIX_REQUEST_RENAME => handle_rename(runtime, request),
        POSIX_REQUEST_FSTAT => handle_fstat(runtime, request),
        POSIX_REQUEST_FSTATFS => mapping::statfs(runtime, request),
        POSIX_REQUEST_READ_DIR => handle_read_dir(runtime, request),
        POSIX_REQUEST_READ_DIR_BIASED => io::handle_read_dir_biased(runtime, request),
        POSIX_REQUEST_SEEK => handle_seek(runtime, request),
        POSIX_REQUEST_RMDIR => handle_rmdir(runtime, request),
        POSIX_REQUEST_GETPPID => handle_getppid(runtime, request),
        POSIX_REQUEST_GET_NATIVE_PID => handle_get_native_pid(runtime, request),
        POSIX_REQUEST_GETUID => handle_getuid(runtime, request),
        POSIX_REQUEST_GETEUID => handle_getuid(runtime, request),
        POSIX_REQUEST_GETGID => handle_getgid(runtime, request),
        POSIX_REQUEST_GETEGID => handle_getgid(runtime, request),
        POSIX_REQUEST_GETPGID => handle_getpgid(runtime, request),
        POSIX_REQUEST_GETSID => handle_getsid(runtime, request),
        POSIX_REQUEST_SETPGID => handle_setpgid(runtime, request),
        POSIX_REQUEST_SETSID => handle_setsid(runtime, request),
        POSIX_REQUEST_SPAWN => handle_spawn(runtime, request),
        POSIX_REQUEST_WAITPID => handle_waitpid(runtime, request),
        POSIX_REQUEST_FORK => handle_fork(runtime, request),
        POSIX_REQUEST_EXEC => return handle_exec(runtime, request),
        POSIX_REQUEST_KILL => return handle_kill(runtime, request),
        _ => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    };
    ReplyAction::Reply(reply.0, reply.1, reply.2)
}

fn log_error(prefix: &str, error: RequestError) -> nanami_runtime::NanamiError {
    log_request_error(prefix, error);
    nanami_runtime::NanamiError::from(error)
}

pub(crate) fn log_request_error(prefix: &str, error: RequestError) {
    nanami_runtime::print!("{}", prefix);
    nanami_runtime::println!("{:?}", error);
}

nanami_runtime::nanami_entry!(nanami_main);
