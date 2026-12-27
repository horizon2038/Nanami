//! Per-descriptor procfs information. Resolve the description on every
//! read. Never retain the file or a reference to the guest's output area.
use super::*;
use core::fmt::Write;

pub(super) fn write(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    out: &mut impl Write,
) -> Result<(), i32> {
    let file = runtime.linux_file(pid, fd).ok_or(ENOENT)?;
    let mut flags = sys_fcntl(runtime, pid, fd, LINUX_F_GETFL, 0)?;
    if file.flags & LINUX_FD_CLOEXEC != 0 {
        flags |= LINUX_O_CLOEXEC;
    }
    let pos = if file.has_posix_backend() || file.kind == LinuxFileKind::MemoryFile {
        match sys_lseek(runtime, pid, fd, 0, posix::POSIX_SEEK_CUR) {
            Ok(n) => n,
            Err(ESPIPE) => 0,
            Err(error) => return Err(error),
        }
    } else {
        file.offset
    };
    writeln!(out, "pos:\t{}\nflags:\t0{:o}", pos, flags).map_err(|_| EIO)?;
    if file.kind == LinuxFileKind::Drm {
        virtgpu::write_fdinfo(runtime, file.resource, out)?;
    }
    Ok(())
}
