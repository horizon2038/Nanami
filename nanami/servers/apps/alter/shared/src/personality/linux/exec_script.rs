//! Linux #! decoding and argv splicing, before replacing the old address space.
use super::{ExecStringSnapshot, E2BIG, ENOEXEC, LINUX_EXEC_SNAPSHOT_BYTES};

pub(super) const HEADER_BYTES: usize = 256;
pub(super) const MAX_INTERPRETERS: usize = 5;

pub(super) struct Script<'a> {
    pub interpreter: &'a [u8],
    pub argument: Option<&'a [u8]>,
}

pub(super) fn parse(header: &[u8]) -> Result<Script<'_>, i32> {
    if !header.starts_with(b"#!") {
        return Err(ENOEXEC);
    }
    let header = &header[..header.len().min(HEADER_BYTES)];
    let newline = header.iter().position(|byte| *byte == b'\n');
    let mut end = newline.unwrap_or(header.len());
    let mut start = 2;
    while start < end && matches!(header[start], b' ' | b'\t') {
        start += 1;
    }
    if start == end {
        return Err(ENOEXEC);
    }
    if newline.is_none() && header.len() == HEADER_BYTES {
        if !header[start..]
            .iter()
            .any(|byte| matches!(*byte, b' ' | b'\t' | 0))
        {
            return Err(ENOEXEC);
        }
        end -= 1;
    }
    while end > start && matches!(header[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    let separator = header[start..end]
        .iter()
        .position(|byte| matches!(*byte, b' ' | b'\t' | 0))
        .map_or(end, |index| start + index);
    if separator == start {
        return Err(ENOEXEC);
    }
    let mut argument = separator;
    while argument < end && matches!(header[argument], b' ' | b'\t') {
        argument += 1;
    }
    let argument_end = header[argument..end]
        .iter()
        .position(|byte| *byte == 0)
        .map_or(end, |index| argument + index);
    Ok(Script {
        interpreter: &header[start..separator],
        argument: (argument < argument_end).then_some(&header[argument..argument_end]),
    })
}

pub(super) fn prepend(
    snapshot: &mut ExecStringSnapshot,
    script: &Script<'_>,
    path: &[u8],
) -> Result<(), i32> {
    let skip = usize::from(snapshot.argc != 0);
    let prefix = 2 + usize::from(script.argument.is_some());
    let argc = snapshot.argc - skip + prefix;
    let bytes = script.interpreter.len() + script.argument.map_or(0, |arg| arg.len()) + path.len();
    if snapshot.used.checked_add(bytes).is_none_or(|end| end > LINUX_EXEC_SNAPSHOT_BYTES)
    {
        return Err(E2BIG);
    }
    snapshot.argv_offsets.ensure_len(argc)?;
    snapshot.argv_lens.ensure_len(argc)?;
    snapshot
        .argv_offsets
        .copy_within(skip..snapshot.argc, prefix);
    snapshot.argv_lens.copy_within(skip..snapshot.argc, prefix);
    let mut index = 0;
    for value in [Some(script.interpreter), script.argument, Some(path)]
        .into_iter()
        .flatten()
    {
        unsafe {
            core::ptr::copy_nonoverlapping(
                value.as_ptr(),
                (snapshot.buffer + snapshot.used) as *mut u8,
                value.len(),
            );
        }
        snapshot.argv_offsets[index] = snapshot.used;
        snapshot.argv_lens[index] = value.len();
        snapshot.used += value.len();
        index += 1;
    }
    snapshot.argc = argc;
    Ok(())
}
