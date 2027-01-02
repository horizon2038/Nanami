//! Task affinity follows Alpha's placement and survives fork and exec.
use super::{EFAULT, EINVAL, EIO, ESRCH, LINUX_CPU_MASK_BYTES, Runtime, Word, map_request_error};

fn task_mask(
    runtime: &mut Runtime,
    caller: Word,
    target: Word,
    requested: Option<Word>,
) -> Result<Word, i32> {
    let pid = if target == 0 { caller } else { target };
    let index = runtime.managed_slot(pid).ok_or(ESRCH)?;
    let task = &runtime.managed[index];
    if task.exited
        || (caller != pid
            && runtime.managed_process(caller).ok_or(ESRCH)?.rootfs.leader != task.rootfs.leader)
    {
        return Err(ESRCH);
    }
    let old = task.cpu_mask;
    if old != 0 && requested.is_none_or(|mask| mask == old) {
        return Ok(old);
    }

    // The caller is fault-blocked. A sibling can be running on another CPU
    // or waiting for an emulated syscall. Never resume a parked sibling.
    let pcb = task.pcb;
    let stop = requested.is_some()
        && pid != caller
        && super::private_memory::active_vm_user(runtime, index, task.vm_group);
    if stop {
        super::fault_peer::suspend(runtime, pid, pcb).map_err(|_| EIO)?;
    }
    let result = nanami_runtime::supervised::affinity(pid, requested)
        .map_err(map_request_error)
        .map(|(mask, cpu)| {
            runtime.note_guest_cpu(pid, cpu);
            mask
        });
    // A transport error may conceal a successful move. Re-query on the next
    // read, and keep an unknown mask out of the local receiver.
    let task = &mut runtime.managed[index];
    task.cpu_mask = result.unwrap_or(0);
    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
    if requested.is_some() && task.cpu_mask != old {
        task.burst.affinity_changed();
    }
    if stop && a9n_abi::arch::process_control_block::resume(pcb).is_err() {
        let _ = nanami_runtime::request_process_kill(pid, 11);
        return Err(EIO);
    }
    result
}

pub(super) fn sys_getcpu(
    runtime: &mut Runtime,
    pid: Word,
    cpu: Word,
    node: Word,
) -> Result<Word, i32> {
    // Both outputs are optional unsigned ints. The guest has one NUMA node.
    let mut result = Ok(0);
    if cpu != 0 {
        let current = runtime.guest_cpu(pid).ok_or(super::EOPNOTSUPP)?;
        result = super::write_guest_u32(runtime, pid, cpu, current as u32).map(|()| 0);
    }
    if node != 0 {
        super::write_guest_u32(runtime, pid, node, 0)?;
    }
    result
}

pub(super) fn sys_sched_setaffinity(
    runtime: &mut Runtime,
    caller: Word,
    target: Word,
    cpuset_size: Word,
    mask: Word,
) -> Result<Word, i32> {
    let bytes = cpuset_size.min(LINUX_CPU_MASK_BYTES);
    if bytes == 0 {
        return Err(EINVAL);
    }
    if mask == 0 {
        return Err(EFAULT);
    }
    super::read_target_memory(runtime, caller, mask, bytes).map_err(|_| EFAULT)?;
    let mut requested = [0u8; LINUX_CPU_MASK_BYTES];
    // Short masks are zero extended. Extra bytes name unsupported CPUs.
    // SAFETY: read_target_memory staged exactly this many bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(
            runtime.posix_scratch as *const u8,
            requested.as_mut_ptr(),
            bytes,
        );
    }
    let requested = Word::from_ne_bytes(requested);
    if requested == 0 {
        return Err(EINVAL);
    }
    task_mask(runtime, caller, target, Some(requested))?;
    Ok(0)
}

pub(super) fn sys_sched_getaffinity(
    runtime: &mut Runtime,
    caller: Word,
    target: Word,
    cpuset_size: Word,
    mask: Word,
) -> Result<Word, i32> {
    if cpuset_size < LINUX_CPU_MASK_BYTES || cpuset_size % LINUX_CPU_MASK_BYTES != 0 {
        return Err(EINVAL);
    }
    if mask == 0 {
        return Err(EFAULT);
    }
    let effective = task_mask(runtime, caller, target, None)?;
    // The raw syscall returns and writes one word. libc zeroes a longer tail.
    super::write_guest_words(runtime, caller, mask, [effective]).map_err(|_| EFAULT)?;
    Ok(LINUX_CPU_MASK_BYTES)
}
