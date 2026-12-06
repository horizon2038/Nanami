//! Production POSIX path limits, normalization and forwarding-buffer layout.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
type Word = usize;
const OS_RESPONSE_OK: Word = 0;
mod posix {
    pub use nanami_uapi::posix::*;
}
mod vfs {
    pub use nanami_uapi::vfs::*;
}
#[path = "../../nanami/servers/apps/posix-server/src/path.rs"]
mod path;
#[path = "../../nanami/servers/apps/posix-server/src/state.rs"]
mod state;

const ALSA: &str = "/alter/linux/debian/rootfs/usr/share/alsa/ucm2/MediaTek/mt8183/mt8183_mt6358_ts3a227_max98357/mt8183_mt6358_ts3a227_max98357.conf";

fn resolved(cwd: &[u8], input: &[u8]) -> Vec<u8> {
    let (bytes, len) = path::resolve_path(cwd, input).expect("valid path rejected");
    bytes[..len].to_vec()
}

#[test]
fn debian_alsa_cleanup_accepts_both_the_original_path_and_dpkg_suffixes() {
    assert_eq!(ALSA.len(), 129);
    for suffix in ["", ".dpkg-new", ".dpkg-tmp", ".dpkg-old"] {
        let input = format!("{ALSA}{suffix}");
        assert_eq!(resolved(b"/", input.as_bytes()), input.as_bytes());
    }
}

#[test]
fn full_paths_and_deep_relative_paths_have_no_sixteen_component_limit() {
    assert_eq!(state::PATH_MAX, 4096);
    for len in [128, 129, 255, 256, 512, 4095, 4096] {
        let mut input = vec![b'a'; len];
        for index in (0..len).step_by(16) {
            input[index] = b'/';
        }
        if input[len - 1] == b'/' {
            input[len - 1] = b'a';
        }
        assert_eq!(resolved(b"/", &input), input);
    }
    let cwd = format!("/{}", vec!["directory"; 40].join("/"));
    let expected = format!("{cwd}/file");
    assert_eq!(
        resolved(cwd.as_bytes(), b"./child/../file"),
        expected.as_bytes()
    );
    assert_eq!(resolved(b"/base", b"../../../../a//b/./../c/"), b"/a/c");
}

#[test]
fn overlong_and_invalid_inputs_do_not_escape_the_forwarding_buffers() {
    assert!(path::resolve_path(b"/", &vec![b'a'; state::PATH_MAX + 1]).is_none());
    assert!(path::resolve_path(b"/base", &vec![b'a'; state::PATH_MAX]).is_none());
    assert!(path::resolve_path(b"/", b"/a\0b").is_none());
    assert!(state::VFS_PATH_OFFSET + state::PATH_MAX <= state::VFS_PATH2_OFFSET);
    assert!(state::VFS_PATH2_OFFSET + state::PATH_MAX <= state::VFS_IO_OFFSET);
    assert!(state::VFS_IO_OFFSET < state::VFS_SHM_BYTES);
    let mut memory = vec![0xcc; state::VFS_SHM_BYTES];
    let runtime = state::Runtime {
        vfs_port: 0,
        vfs_provider_pid: 0,
        vfs_shm: memory.as_mut_ptr() as Word,
        vfs_shm_size: memory.len(),
        sessions: Vec::new(),
        open_files: [state::OpenFile::EMPTY; state::MAX_OPEN_FILES],
        next_posix_pid: 1,
        cached_owner_pid: 0,
        cached_session_index: state::INVALID_SESSION_INDEX,
    };
    let first = vec![b'a'; state::PATH_MAX];
    let second = vec![b'b'; state::PATH_MAX];
    path::write_vfs_path(&runtime, state::VFS_PATH_OFFSET, &first);
    path::write_vfs_path(&runtime, state::VFS_PATH2_OFFSET, &second);
    assert_eq!(
        &memory[state::VFS_PATH_OFFSET..state::VFS_PATH_OFFSET + first.len()],
        first
    );
    assert_eq!(
        &memory[state::VFS_PATH2_OFFSET..state::VFS_PATH2_OFFSET + second.len()],
        second
    );
    assert!(memory[state::VFS_IO_OFFSET..]
        .iter()
        .all(|&byte| byte == 0xcc));
}

#[test]
fn client_shared_memory_bounds_are_checked_before_reading_a_path() {
    let mut memory = vec![0xcc; 512];
    memory[8..8 + ALSA.len()].copy_from_slice(ALSA.as_bytes());
    let mut session = state::Session::EMPTY;
    session.shm_local = memory.as_ptr() as Word;
    session.shm_size = memory.len();
    session.cwd[0] = b'/';
    session.cwd_len = 1;
    let runtime = state::Runtime {
        vfs_port: 0,
        vfs_provider_pid: 0,
        vfs_shm: 0,
        vfs_shm_size: 0,
        sessions: vec![session],
        open_files: [state::OpenFile::EMPTY; state::MAX_OPEN_FILES],
        next_posix_pid: 1,
        cached_owner_pid: 0,
        cached_session_index: state::INVALID_SESSION_INDEX,
    };
    let (output, len) = path::resolve_client_path(&runtime, 0, 8, ALSA.len()).unwrap();
    assert_eq!(&output[..len], ALSA.as_bytes());
    for (offset, bytes) in [(0, 0), (0, 513), (Word::MAX, 2), (8, state::PATH_MAX + 1)] {
        assert!(path::resolve_client_path(&runtime, 0, offset, bytes).is_none());
    }
}
