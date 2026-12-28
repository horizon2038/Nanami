//! Task metadata, without changing executable identity or granting privileges.
use super::*;

// The mounted identity is immutable. Accept a no-op, never a transition
// that would leave the filesystem acting on behalf of the previous user.
pub(super) fn setid(current: u32, id: Word) -> Result<Word, i32> {
    if id as u32 == current && current != u32::MAX {
        return Ok(0);
    }
    Err(if current == 0 { EOPNOTSUPP } else { EPERM })
}

pub(super) fn setresid(current: u32, args: [Word; 6]) -> Result<Word, i32> {
    for &id in &args[..3] {
        if id as u32 != u32::MAX {
            setid(current, id)?;
        }
    }
    Ok(0)
}

pub(super) fn prctl(runtime: &mut Runtime, pid: Word, args: [Word; 6]) -> Result<Word, i32> {
    match args[0] as u32 {
        3 => Ok(runtime.managed_process(pid).ok_or(ESRCH)?.dumpable as Word),
        4 => {
            if args[1] > 1 {
                return Err(EINVAL);
            }
            runtime.set_dumpable(pid, args[1] != 0).ok_or(ESRCH)?;
            Ok(0)
        }
        36 | 37 => {
            // PR_SET/GET_CHILD_SUBREAPER belongs to the process, not its
            // calling thread. Fork does not inherit it; exec preserves it.
            runtime.managed_process(pid).ok_or(ESRCH)?;
            let group = runtime.thread_group(pid);
            if args[0] == 36 {
                runtime.managed_process_mut(group).ok_or(ESRCH)?.child_subreaper = args[1] != 0;
            } else {
                let value = runtime.managed_process(group).ok_or(ESRCH)?.child_subreaper as u32;
                copyout_owned(runtime, pid, args[1], &value.to_ne_bytes())?;
            }
            Ok(0)
        }
        7 => Ok(runtime.managed_process(pid).ok_or(ESRCH)?.keep_capabilities as Word),
        8 => {
            if args[1] > 1 { return Err(EINVAL); }
            runtime.managed_process_mut(pid).ok_or(ESRCH)?.keep_capabilities = args[1] != 0;
            Ok(0)
        }
        15 => {
            // PR_SET_NAME: 15 bytes plus terminating NUL, per thread.
            let mut name = [0; 16];
            let mut copied = 0;
            while copied < 15 {
                let address = args[1].checked_add(copied).ok_or(EFAULT)?;
                let chunk = (15 - copied).min(LINUX_PAGE_SIZE - address % LINUX_PAGE_SIZE);
                let target = &mut name[copied..copied + chunk];
                copyin_bytes(runtime, pid, address, target)?;
                if let Some(nul) = target.iter().position(|byte| *byte == 0) {
                    target[nul..].fill(0);
                    break;
                }
                copied += chunk;
            }
            runtime.managed_process_mut(pid).ok_or(ESRCH)?.comm = name;
            #[cfg(feature = "syscall-scope")]
            {
                let provider = runtime.timer_port;
                let reader = &mut runtime.clock_reader;
                let _command = runtime.syscall_scope.command(
                    pid, &name, || reader.sample(provider).ok().and_then(|(ticks, rate)|
                        crate::common::scope_controller::nanoseconds(ticks as u64, rate as u64)),
                ).map_err(|_| EINVAL)?;
                #[cfg(not(test))]
                match _command {
                    crate::common::scope_controller::Command::Started { .. } =>
                        crate::state::page_window::report_lease_diagnostics("begin", pid),
                    crate::common::scope_controller::Command::Stopped(summary) => {
                        crate::state::page_window::report_lease_diagnostics("end", pid);
                        // Emitted only after the timed scope stops. Syscall-fault
                        // totals INCLUDE dispatch; do not add both as exclusive time.
                        nanami_runtime::println!("[alter.scope-events] epoch={} valid={} start={} end={} clock={}",
                            summary.epoch, summary.valid, summary.start, summary.end,
                            crate::common::scope_controller::SCOPE_CLOCK);
                        let r = runtime.syscall_scope.routes;
                        nanami_runtime::println!("[alter.scope-utd] epoch={} other={} fast={} saved={} private={} shared={} declined={}",
                            summary.epoch, r.other, r.fast, r.saved, r.private, r.shared, r.declined);
                        nanami_runtime::println!("[alter.scope-peer] epoch={} eligible={} longest={} handbacks={} local={}",
                            summary.epoch, r.eligible, r.longest, r.handbacks, r.local);
                        let placements = runtime.syscall_scope.placements();
                        nanami_runtime::println!("[alter.scope-moves] epoch={} rows={}", summary.epoch, placements.len());
                        for p in placements {
                            nanami_runtime::println!("[alter.scope-move] epoch={} number={} startup={} local={} accepted={} declined={} failed={}",
                                summary.epoch, p.number, p.startup, p.local, p.accepted, p.declined, p.failed);
                        }
                        let callers = runtime.syscall_scope.caller_rows();
                        nanami_runtime::println!("[alter.scope-callers] epoch={} rows={} version=1", summary.epoch, callers.len());
                        for row in callers {
                            use crate::common::scope_callers::Hex;
                            let c = &row.counts;
                            nanami_runtime::println!("[alter.scope-caller] epoch={} pid={} tgid={} comm={} image={} number={} counts={},{},{},{},{},{},{},{},{},{} ns={}",
                                summary.epoch, row.identity.pid, row.identity.tgid, Hex(&row.identity.comm),
                                Hex(&row.identity.image), row.number,
                                c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9], row.elapsed);
                        }
                        // Keep caller v1 rows compatible with native observers.
                        // A tail row refers to the same ordered caller array.
                        let tails = callers.iter().filter(|row| row.tail.calls != 0).count();
                        nanami_runtime::println!("[alter.scope-tails] epoch={} rows={} min_ns={}",
                            summary.epoch, tails, crate::common::scope_callers::SLOW_NS);
                        for (index, row) in callers.iter().enumerate() {
                            if row.tail.calls != 0 {
                                nanami_runtime::println!("[alter.scope-tail] epoch={} index={} calls={} ns={} max_ns={}",
                                    summary.epoch, index, row.tail.calls, row.tail.elapsed, row.tail.maximum);
                            }
                        }
                        if let Some(rows) = runtime.syscall_scope.event_totals() {
                            for (name, row) in crate::common::scope_controller::EVENT_NAMES.iter().zip(rows) {
                                nanami_runtime::println!("[alter.scope-event] epoch={} kind={} calls={} ns={}",
                                    summary.epoch, name, row.calls, row.ticks);
                            }
                        }
                        if let Some(rows) = runtime.syscall_scope.mmap_totals() {
                            for (name, row) in crate::common::scope_controller::MMAP_PHASE_NAMES.iter().zip(rows) {
                                nanami_runtime::println!("[alter.scope-mmap] epoch={} phase={} calls={} ns={}",
                                    summary.epoch, name, row.calls, row.ticks);
                            }
                        }
                        if let Some(rows) = runtime.syscall_scope.shared_totals() {
                            for (name, row) in crate::common::scope_controller::SHARED_PHASE_NAMES.iter().zip(rows) {
                                nanami_runtime::println!("[alter.scope-shared] epoch={} phase={} calls={} ns={}",
                                    summary.epoch, name, row.calls, row.ticks);
                            }
                        }
                        if let Some(rows) = runtime.syscall_scope.io_totals() {
                            for (name, row) in crate::common::scope_controller::IO_PHASE_NAMES.iter().zip(rows) {
                                nanami_runtime::println!("[alter.scope-io] epoch={} phase={} calls={} ns={}",
                                    summary.epoch, name, row.calls, row.ticks);
                            }
                        }
                        let graphics = runtime.syscall_scope.graphics_totals();
                        nanami_runtime::println!(
                            "[alter.scope-graphics] epoch={} regions={} full={} pixels={} copied-bytes={} page-queries={} publishes={} publish-errors={} overflow={}",
                            summary.epoch, graphics.regions, graphics.full_regions, graphics.pixels,
                            graphics.copied_bytes, graphics.page_queries, graphics.publishes,
                            graphics.publish_errors, graphics.overflow,
                        );
                        let gaps = runtime.syscall_scope.gaps();
                        nanami_runtime::println!("[alter.scope-waits] epoch={} min_ns={} rows={} truncated={}",
                            summary.epoch, crate::common::scope_gaps::LONG_GAP_NS, gaps.waits.len(), gaps.truncated);
                        for (w, bin) in &gaps.waits {
                            nanami_runtime::println!("[alter.scope-wait] epoch={} pid={} parent={} syscall={} deadline={} count={} fd={} events={} pipe={} end={} transport={} peer_port={} readers={} writers={} bytes={} samples={} ns={}",
                                summary.epoch, w.pid, w.parent, w.number.map_or(-1, |n| n as isize),
                                w.deadline, w.count, w.fd.unwrap_or(-1), w.events, w.pipe_id, w.pipe_end,
                                w.transport, w.peer_port, w.readers, w.writers, w.bytes, bin.calls, bin.ns);
                        }
                        let populated = gaps.turns.iter().flatten().filter(|bin| bin.calls != 0).count();
                        nanami_runtime::println!("[alter.scope-turns] epoch={} rows={}", summary.epoch, populated);
                        for (name, bins) in crate::common::scope_gaps::TURN_NAMES.iter().zip(&gaps.turns) {
                            for (bucket, bin) in bins.iter().enumerate() {
                                if bin.calls != 0 {
                                    nanami_runtime::println!("[alter.scope-turn] epoch={} kind={} bucket={} calls={} ns={}",
                                        summary.epoch, name, bucket, bin.calls, bin.ns);
                                }
                            }
                        }
                        if !gaps.syscall_pairs.is_empty() {
                            let active = |row: &[crate::common::scope_gaps::Bin; 2]| row.iter().any(|b| b.calls != 0);
                            let count = gaps.syscall_pairs.iter().filter(|row| active(row)).count();
                            nanami_runtime::println!("[alter.scope-pairs] epoch={} rows={}", summary.epoch, count);
                            for (number, row) in gaps.syscall_pairs.iter().enumerate() {
                                if active(row) {
                                    nanami_runtime::println!("[alter.scope-pair] epoch={} number={} same={}/{} other={}/{}",
                                        summary.epoch, number, row[0].calls, row[0].ns, row[1].calls, row[1].ns);
                                }
                            }
                        }
                        for (kind, bins) in gaps.bins.iter().enumerate() {
                            let name = crate::common::scope_gaps::GAP_NAMES[kind];
                            nanami_runtime::println!("[alter.scope-gap-max] epoch={} kind={} ns={}",
                                summary.epoch, name, gaps.maximum_ns[kind]);
                            for (bucket, bin) in bins.iter().enumerate() {
                                nanami_runtime::println!("[alter.scope-gap-bin] epoch={} kind={} bucket={} upper={} calls={} ns={}",
                                    summary.epoch, name, bucket,
                                    crate::common::scope_gaps::LIMITS_NS[bucket], bin.calls, bin.ns);
                            }
                        }
                        for (rank, gap) in gaps.top().iter().enumerate() {
                            nanami_runtime::println!("[alter.scope-gap] epoch={} rank={} kind={} ns={} from={}/{}/{} to={}/{}/{}",
                                summary.epoch, rank, crate::common::scope_gaps::GAP_NAMES[gap.kind as usize], gap.ns,
                                gap.from.kind, gap.from.identifier, gap.from.detail,
                                gap.to.kind, gap.to.identifier, gap.to.detail);
                        }
                    }
                    _ => {},
                }
            }
            Ok(0)
        }
        16 => {
            // PR_GET_NAME always copies TASK_COMM_LEN bytes.
            let name = runtime.managed_process(pid).ok_or(ESRCH)?.comm;
            copyout_owned(runtime, pid, args[1], &name)?;
            Ok(0)
        }
        23 | 24 => {
            runtime.managed_process(pid).ok_or(ESRCH)?;
            // PR_CAPBSET_DROP requires CAP_SETPCAP, including when the
            // requested bit is already absent. Fixed identities have none.
            if args[0] as u32 == 24 { return Err(EPERM); }
            // PR_CAPBSET_READ queries the bounding set, not the effective
            // mask. No capability can be acquired on exec in this model.
            if args[1] > nanami_uapi::alter::LINUX_CAP_LAST_CAP { return Err(EINVAL); }
            Ok(0)
        }
        38 | 39 => {
            // PR_SET/GET_NO_NEW_PRIVS, inherited and irreversible.
            if args[2..5].iter().any(|arg| *arg != 0) || (args[0] == 39 && args[1] != 0) {
                return Err(EINVAL);
            }
            let process = runtime.managed_process_mut(pid).ok_or(ESRCH)?;
            if args[0] == 39 {
                return Ok(process.no_new_privs as Word);
            }
            if args[1] != 1 {
                return Err(EINVAL);
            }
            process.no_new_privs = true;
            Ok(0)
        }
        #[cfg(feature = "syscall-scope")]
        0x4e53_0001 => {
            // Private diagnostic readout; not an A9N Kernel ABI. Scope must be
            // stopped and owned by this still-live process. EFAULT retains it.
            use crate::common::scope_controller::REPORT_BYTES;
            use crate::common::syscall_scope::Error;
            // prctl has five ABI arguments; the sixth syscall register is unused.
            if args[2] < REPORT_BYTES || args[3..5].iter().any(|arg| *arg != 0) {
                return Err(EINVAL);
            }
            runtime.managed_process(pid).ok_or(ESRCH)?;
            let packet = runtime.syscall_scope.report(pid).map_err(|error| match error {
                Error::NotOwner => EPERM,
                Error::NoMemory => ENOMEM,
                _ => EINVAL,
            })?;
            copyout_owned(runtime, pid, args[1], &packet)?;
            Ok(packet.len())
        }
        _ => Err(EINVAL),
    }
}
