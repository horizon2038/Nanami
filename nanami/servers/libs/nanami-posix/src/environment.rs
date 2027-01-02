use core::ptr;

use nanami_runtime::{RequestError, Word};

use super::state::{EnvironmentVariable, Runtime, Session, ENV_NAME_MAX, ENV_VALUE_MAX};

pub(crate) fn init_default_environment(session: &mut Session) {
    let _ = set_session_env(
        session,
        b"PATH",
        b"/bin:/usr/bin:/opt/nanami:/opt/nanami/bin",
    );
    let _ = set_session_env(session, b"HOME", b"/");
    let _ = set_session_env(session, b"USER", b"root");
    let _ = set_session_env(session, b"SHELL", b"/bin/shell");
}

pub(crate) fn getenv(
    runtime: &mut Runtime,
    key_offset: Word,
    key_len: Word,
    value_offset: Word,
    capacity: Word,
) -> Result<Word, RequestError> {
    let Some((name, name_len)) = read_client_name(runtime, key_offset, key_len) else {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    };
    let Some(env_index) = find_env_index(&runtime.session, &name[..name_len]) else {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ));
    };
    let env = &runtime.session.env[env_index];
    if env.value_len > capacity {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    if !write_client_bytes(runtime, value_offset, &env.value[..env.value_len]) {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    Ok(env.value_len as Word)
}

pub(crate) fn setenv(
    runtime: &mut Runtime,
    key_offset: Word,
    key_len: Word,
    value_offset: Word,
    value_len: Word,
) -> Result<(), RequestError> {
    let Some((name, name_len)) = read_client_name(runtime, key_offset, key_len) else {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    };
    let Some((value, value_len)) = read_client_value(runtime, value_offset, value_len) else {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    };
    set_session_env(&mut runtime.session, &name[..name_len], &value[..value_len])
        .map_err(|_| RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT))
}

pub(crate) fn unsetenv(
    runtime: &mut Runtime,
    key_offset: Word,
    key_len: Word,
) -> Result<(), RequestError> {
    let Some((name, name_len)) = read_client_name(runtime, key_offset, key_len) else {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    };
    if let Some(env_index) = find_env_index(&runtime.session, &name[..name_len]) {
        runtime.session.env[env_index] = EnvironmentVariable::EMPTY;
    }
    Ok(())
}

pub(crate) fn env_count(runtime: &Runtime) -> Word {
    runtime
        .session
        .env
        .iter()
        .filter(|variable| variable.active)
        .count()
}

pub(crate) fn env_at(
    runtime: &mut Runtime,
    target: Word,
    out_offset: Word,
    max_len: Word,
) -> Result<(Word, Word), RequestError> {
    let mut seen = 0usize;
    for env in runtime.session.env.iter() {
        if !env.active {
            continue;
        }
        if seen == target {
            let needed = env.name_len + 1 + env.value_len;
            let session = &runtime.session;
            if needed > max_len || out_offset.saturating_add(needed) > session.shm_size as usize {
                return Err(RequestError::Status(
                    nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
                ));
            }
            unsafe {
                let dst = (session.shm_local as usize + out_offset) as *mut u8;
                ptr::copy_nonoverlapping(env.name.as_ptr(), dst, env.name_len);
                *dst.add(env.name_len) = b'=';
                ptr::copy_nonoverlapping(
                    env.value.as_ptr(),
                    dst.add(env.name_len + 1),
                    env.value_len,
                );
            }
            return Ok((env.name_len, env.value_len));
        }
        seen += 1;
    }
    Err(RequestError::Status(
        nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
    ))
}

fn read_client_name(
    runtime: &Runtime,
    offset: usize,
    len: usize,
) -> Option<([u8; ENV_NAME_MAX], usize)> {
    let session = &runtime.session;
    if len == 0 || len > ENV_NAME_MAX || offset.checked_add(len)? > session.shm_size as usize {
        return None;
    }
    let input = unsafe {
        core::slice::from_raw_parts((session.shm_local as usize + offset) as *const u8, len)
    };
    if !valid_env_name(input) {
        return None;
    }
    let mut out = [0u8; ENV_NAME_MAX];
    out[..len].copy_from_slice(input);
    Some((out, len))
}

fn read_client_value(
    runtime: &Runtime,
    offset: usize,
    len: usize,
) -> Option<([u8; ENV_VALUE_MAX], usize)> {
    let session = &runtime.session;
    if len > ENV_VALUE_MAX || offset.checked_add(len)? > session.shm_size as usize {
        return None;
    }
    let input = unsafe {
        core::slice::from_raw_parts((session.shm_local as usize + offset) as *const u8, len)
    };
    let mut out = [0u8; ENV_VALUE_MAX];
    out[..len].copy_from_slice(input);
    Some((out, len))
}

fn write_client_bytes(runtime: &Runtime, offset: usize, bytes: &[u8]) -> bool {
    let session = &runtime.session;
    if offset.saturating_add(bytes.len()) > session.shm_size as usize {
        return false;
    }
    unsafe {
        ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            (session.shm_local as usize + offset) as *mut u8,
            bytes.len(),
        );
    }
    true
}

fn valid_env_name(name: &[u8]) -> bool {
    if name.is_empty() {
        return false;
    }
    for byte in name.iter() {
        if *byte == b'=' || *byte == 0 {
            return false;
        }
    }
    true
}

fn find_env_index(session: &Session, name: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    while i < session.env.len() {
        let env = session.env[i];
        if env.active && env.name_len == name.len() && env.name[..env.name_len] == name[..] {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn set_session_env(session: &mut Session, name: &[u8], value: &[u8]) -> Result<(), ()> {
    if !valid_env_name(name) || name.len() > ENV_NAME_MAX || value.len() > ENV_VALUE_MAX {
        return Err(());
    }
    let mut target = find_env_index(session, name);
    if target.is_none() {
        let mut i = 0usize;
        while i < session.env.len() {
            if !session.env[i].active {
                target = Some(i);
                break;
            }
            i += 1;
        }
    }
    let Some(index) = target else {
        return Err(());
    };
    let mut env = EnvironmentVariable::EMPTY;
    env.active = true;
    env.name_len = name.len();
    env.value_len = value.len();
    env.name[..name.len()].copy_from_slice(name);
    env.value[..value.len()].copy_from_slice(value);
    session.env[index] = env;
    Ok(())
}
