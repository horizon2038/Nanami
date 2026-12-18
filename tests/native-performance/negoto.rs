#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
pub use nanami_uapi as uapi;
#[path = "../../nanami/servers/apps/negoto/src/graphics.rs"]
mod graphics;
mod abi {
    pub const ALTER_PATH_MAX: usize = 256;
}
mod vfs { pub use nanami_uapi::vfs::PathCredentials; }
#[path = "../../nanami/servers/apps/alter/shared/src/common/context.rs"]
mod context;
use context::RootfsContext;
#[path = "../../nanami/servers/core-services/system-manager/src/startup_manifest.rs"]
mod startup_manifest;

#[test]
fn graphics_resolution_defaults_and_creation_override() {
    use uapi::alter::FramebufferSize;
    assert_eq!(graphics::resolution(false, None, None).unwrap(), None);
    assert_eq!(graphics::resolution(true, None, None).unwrap(), None);
    assert_eq!(
        graphics::resolution(true, None, Some("1024x768")).unwrap(),
        FramebufferSize::new(1024, 768)
    );
    assert_eq!(
        graphics::resolution(true, Some("1280x720"), Some("1024x768")).unwrap(),
        FramebufferSize::new(1280, 720)
    );
    assert_eq!(
        graphics::resolution(true, Some("1280x720"), Some("invalid")).unwrap(),
        FramebufferSize::new(1280, 720)
    );
}

#[test]
fn resolution_rejects_invalid_and_non_graphical_requests() {
    for value in [
        "",
        "1280",
        "0x720",
        "1280x0",
        "-1x720",
        "1280x720x2",
        "65536x65536",
    ] {
        assert!(
            graphics::resolution(true, Some(value), None).is_err(),
            "{value}"
        );
        assert!(
            graphics::resolution(true, None, Some(value)).is_err(),
            "{value}"
        );
    }
    assert!(graphics::resolution(false, Some("1280x720"), None).is_err());
    assert!(graphics::resolution(false, None, Some("1280x720")).is_err());
}

#[test]
fn rootfs_startup_preserves_arguments_instead_of_silently_ignoring_them() {
    let entry = startup_manifest::parse_system_list_line(
        "  negoto-service 20 /bin/negoto  serve  # daemon",
    )
    .unwrap();
    assert_eq!(entry.name, "negoto-service");
    assert_eq!(entry.priority, 20);
    assert_eq!(entry.path, "/bin/negoto");
    assert_eq!(entry.arguments.trim(), "serve");
    assert!(
        startup_manifest::parse_system_list_line("shell 16 /bin/shell")
            .unwrap()
            .arguments
            .is_empty()
    );
    assert!(startup_manifest::parse_system_list_line("x 32 /bin/x").is_none());
    assert!(startup_manifest::parse_system_list_line("# empty").is_none());
}

#[test]
fn backing_roots_never_accept_dot_components_or_the_native_root() {
    for path in [
        b"/".as_slice(),
        b"relative",
        b"/a/..",
        b"/a/../b",
        b"/a/./b",
        b"/a//b",
        b"/a/",
        b"/a\0b",
    ] {
        assert!(
            RootfsContext::new(path, b"/bin/busybox", false).is_none(),
            "{path:?}"
        );
    }
    assert!(RootfsContext::new(b"/bundle/rootfs", b"/bin/../busybox", false).is_none());
}

#[test]
fn a_host_looking_guest_path_does_not_bypass_container_root() {
    let context = RootfsContext::new(b"/bundle/rootfs", b"/bin/busybox", true).unwrap();
    let mut bytes = [0; 256];
    let len = context
        .host_path(b"/bundle/rootfs/secret", &mut bytes)
        .unwrap();
    assert_eq!(&bytes[..len], b"/bundle/rootfs/bundle/rootfs/secret");
    let len = context.host_path(b"/", &mut bytes).unwrap();
    assert_eq!(&bytes[..len], b"/bundle/rootfs");
    assert!(context.readonly);
    assert!(context.prepared);
    assert!(context.host_path(b"/../../etc", &mut bytes).is_none());
}

#[test]
fn executable_and_path_buffers_are_checked_without_partial_updates() {
    let mut context = RootfsContext::new(b"/bundle/rootfs", b"/bin/busybox", false).unwrap();
    let mut bytes = [0; 8];
    assert!(context.host_path(b"/bin/busybox", &mut bytes).is_none());
    assert_eq!(bytes, [0; 8]);
    assert!(context.set_executable(b"../native").is_none());
    let mut too_long = vec![b'a'; abi::ALTER_PATH_MAX];
    too_long[0] = b'/';
    assert!(context.set_executable(&too_long).is_none());
    assert!(RootfsContext::new(&too_long, b"/bin/sh", false).is_none());
    assert!(RootfsContext::new(b"/bundle/rootfs", &too_long, false).is_none());
    assert_eq!(
        &context.executable[..context.executable_len],
        b"/bin/busybox"
    );
}
