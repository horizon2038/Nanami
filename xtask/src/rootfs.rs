use crate::{cli::Common, payload, util};
#[path = "rootfs_archive.rs"]
mod archive;
use anyhow::{ensure, Context, Result};
use ext2_image::ImageBuilder;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn path(root: &Path, args: &Common) -> PathBuf {
    args.rootfs
        .as_ref()
        .map(|p| util::absolute(root, p))
        .unwrap_or_else(|| {
            root.join("out")
                .join(if args.arch == crate::cli::Arch::X86_64 {
                    "ext2.img"
                } else {
                    "ext2-aarch64.img"
                })
        })
}

pub fn create(root: &Path, args: &Common) -> Result<PathBuf> {
    args.platform()?;
    let out = path(root, args);
    ensure!(
        !out.exists() || args.rebuild_rootfs,
        "rootfs exists: {}. Reuse it, or pass --rebuild-rootfs to discard its guest data",
        out.display()
    );
    let mut builder =
        ImageBuilder::with_block_size(args.size_mib as u64 * 1024 * 1024, args.rootfs_block_size)?;
    builder.set_label("Nanami ext2")?;
    for dir in [
        "/nanami",
        "/bin",
        "/www",
        "/.honoka",
        "/alter",
        "/alter/linux",
        "/alter/freebsd",
    ] {
        builder.add_directory(dir, 0o755)?;
    }
    for guest in ["linux", "freebsd"] {
        for dir in [
            "bin",
            "etc",
            "dev",
            "tmp",
            "usr",
            "usr/bin",
            "sbin",
            "usr/sbin",
            "opt",
            "opt/nanami",
        ] {
            builder.add_directory(
                &format!("/alter/{guest}/{dir}"),
                if dir == "tmp" { 0o777 } else { 0o755 },
            )?;
        }
        crate::terminfo::install(&mut builder, guest)?;
    }
    let system = payload::manifest(root, "system-list", args.arch)?;
    let session = payload::manifest(root, "session-list", args.arch)?;
    builder.add_file("/nanami/system-list", 0o644, system.clone())?;
    builder.add_file("/nanami/session-list", 0o644, session.clone())?;
    for name in ["index.html", "style.css"] {
        builder.add_file(
            &format!("/www/{name}"),
            0o644,
            fs::read(root.join("nanami/servers/apps/http-server/src").join(name))?,
        )?;
    }
    let theme = root.join("nanami/servers/apps/honoka/assets/themes");
    let config = fs::read(theme.join("config")).context("Honoka theme config")?;
    ensure!(!config.is_empty(), "Honoka theme config is empty");
    builder.add_file("/.honoka/config", 0o644, config)?;
    let mut themes = util::regular_files(&theme)?
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "theme"))
        .collect::<Vec<_>>();
    themes.sort();
    ensure!(!themes.is_empty(), "no Honoka themes");
    for file in themes {
        builder.add_file(
            &format!("/.honoka/{}", util::name(&file)?),
            0o644,
            fs::read(&file)?,
        )?;
    }

    // Put startup applications first to preserve efficient sequential reading.
    let order = [system, session]
        .iter()
        .flat_map(|b| {
            String::from_utf8_lossy(b)
                .lines()
                .filter_map(|line| {
                    if line.trim_start().starts_with('#') {
                        return None;
                    }
                    line.split_whitespace()
                        .nth(2)
                        .and_then(|p| p.strip_prefix("/bin/"))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut apps = payload::rootfs_apps(root, args)?;
    apps.sort_by_key(|a| {
        (
            order
                .iter()
                .position(|n| n == &a.name)
                .unwrap_or(usize::MAX),
            a.name.clone(),
        )
    });
    for app in apps {
        let source = payload::artifact(root, args, &app);
        let data = fs::read(&source).with_context(|| {
            format!(
                "missing app {}; run cargo xtask servers first",
                source.display()
            )
        })?;
        payload::validate_elf(&data, args.arch, &source)?;
        if app.name.starts_with("_linux-") {
            add_guest(&mut builder, "linux", &app.name[1..], data)?;
        } else {
            builder.add_file(&format!("/bin/{}", app.name), 0o755, data)?;
        }
    }
    for (guest, directory, omit) in [
        ("linux", &args.linux_bin_dir, args.no_linux_bins),
        ("freebsd", &args.freebsd_bin_dir, args.no_freebsd_bins),
    ] {
        if omit {
            continue;
        }
        let source = directory
            .as_ref()
            .map(|p| util::absolute(root, p))
            .unwrap_or_else(|| root.join(format!("shared-{guest}")));
        // Local shared trees are optional in a clean checkout. An explicitly
        // selected missing tree still fails in overlay_tree.
        if directory.is_none() && !source.exists() {
            continue;
        }
        overlay_tree(
            &mut builder,
            &source,
            &format!("/alter/{guest}/opt/nanami"),
            args,
        )?;
    }
    for (guest, files) in [
        (
            "linux",
            args.linux_bin
                .iter()
                .map(|p| util::absolute(root, p))
                .collect::<Vec<_>>(),
        ),
        (
            "freebsd",
            args.freebsd_bin
                .iter()
                .map(|p| util::absolute(root, p))
                .collect(),
        ),
    ] {
        for file in files {
            ensure!(
                fs::symlink_metadata(&file)?.file_type().is_file(),
                "not a regular payload file: {}",
                file.display()
            );
            let data = fs::read(&file)?;
            payload::validate_elf(&data, args.arch, &file)?;
            let name = util::name(&file)?;
            add_guest(
                &mut builder,
                guest,
                name.strip_suffix(".elf").unwrap_or(name),
                data,
            )?;
        }
    }
    if let Some(overlay) = &args.linux_rootfs_tar {
        archive::overlay(
            &mut builder,
            &util::absolute(root, overlay),
            "/alter/linux",
            args,
        )?;
    }
    if let Some(overlay) = &args.linux_rootfs_dir {
        overlay_tree(
            &mut builder,
            &util::absolute(root, overlay),
            "/alter/linux",
            args,
        )?;
    }
    install_busybox_shell(&mut builder)?;
    if args.dry_run {
        eprintln!(
            "[dry-run] generate ext2 {} ({} MiB); no output written",
            out.display(),
            args.size_mib
        );
    } else {
        util::write_generated(&out, args.rebuild_rootfs, |file| builder.write_file(file))?;
        eprintln!("[xtask] rootfs ready: {}", out.display());
    }
    Ok(out)
}

fn add_guest(builder: &mut ImageBuilder, guest: &str, name: &str, data: Vec<u8>) -> Result<()> {
    let path = format!("/alter/{guest}/bin/{name}");
    builder
        .add_file(&path, 0o755, data)
        .with_context(|| format!("guest payload {path}"))?;
    builder.add_hard_link(&format!("/alter/{guest}/usr/bin/{name}"), &path)?;
    Ok(())
}

fn install_busybox_shell(builder: &mut ImageBuilder) -> Result<()> {
    // :terminal and system() use /bin/sh, even when the command being launched
    // names BusyBox explicitly. Reuse its inode, without replacing a real shell
    // supplied as a payload or in the rootfs overlay.
    let busybox = [
        "/alter/linux/bin/busybox",
        "/alter/linux/opt/nanami/busybox",
        "/alter/linux/opt/nanami/bin/busybox",
    ]
    .into_iter()
    .find(|path| builder.contains(path));
    if let Some(busybox) = busybox {
        for shell in ["/alter/linux/bin/sh", "/alter/linux/usr/bin/sh"] {
            if !builder.contains(shell) {
                builder.add_hard_link(shell, busybox)?;
            }
        }
    }
    Ok(())
}
fn overlay_tree(builder: &mut ImageBuilder, host: &Path, guest: &str, args: &Common) -> Result<()> {
    ensure!(
        fs::symlink_metadata(host)?.file_type().is_dir(),
        "overlay must be a regular directory"
    );
    let mut entries = fs::read_dir(host)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let source = entry.path();
        let destination = format!("{guest}/{}", util::name(&source)?);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !builder.contains(&destination) {
                builder.add_directory(&destination, permissions(&source, 0o755)?)?;
            }
            ensure!(
                builder.is_directory(&destination),
                "overlay directory collides with file: {destination}"
            );
            overlay_tree(builder, &source, &destination, args)?;
        } else if kind.is_file() {
            let data = fs::read(&source)?;
            payload::validate_elf(&data, args.arch, &source)?;
            builder.add_file(&destination, permissions(&source, 0o644)?, data)?;
        } else if kind.is_symlink() {
            let target = fs::read_link(&source)?;
            let target = target.to_str().context("non-UTF8 overlay symlink target")?;
            builder.add_symlink(&destination, target)?;
        } else {
            anyhow::bail!(
                "overlay special files are not supported: {}",
                source.display()
            );
        }
    }
    Ok(())
}
fn permissions(path: &Path, fallback: u16) -> Result<u16> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fallback;
        Ok((fs::metadata(path)?.permissions().mode() & 0o7777) as u16)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(fallback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn fixture() -> (tempfile::TempDir, Common) {
        let root = tempfile::tempdir().unwrap();
        for directory in [
            "nanami/servers/core-services",
            "nanami/servers/apps/sample/src",
            "nanami/servers/apps/http-server/src",
            "nanami/servers/apps/honoka/assets/themes",
            "shared-linux/nested",
        ] {
            fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        for (file, contents) in [
            (
                "nanami/servers/apps/sample/Cargo.toml",
                "[package]\nname='sample_binary'\n",
            ),
            ("nanami/servers/apps/sample/src/main.rs", ""),
            (
                "nanami/servers/apps/http-server/src/index.html",
                "http-html-fixture",
            ),
            (
                "nanami/servers/apps/http-server/src/style.css",
                "http-css-fixture",
            ),
            ("nanami/servers/system-list", "sample 20 /bin/sample\n"),
            ("nanami/servers/session-list", ""),
            ("nanami/servers/apps/honoka/assets/themes/config", "dark"),
            (
                "nanami/servers/apps/honoka/assets/themes/dark.theme",
                "theme-payload",
            ),
            ("shared-linux/nested/game.elf", "guest-executable"),
            ("shared-linux/.hidden", "hidden-payload"),
            ("shared-linux/data.wad", "game-data-payload"),
        ] {
            fs::write(root.path().join(file), contents).unwrap();
        }
        let crate::cli::Task::Rootfs(mut args) =
            crate::cli::Cli::try_parse_from(["xtask", "rootfs"])
                .unwrap()
                .task
        else {
            panic!()
        };
        args.rootfs = Some("fixture.img".into());
        args.linux_rootfs_dir = None;
        args.size_mib = 2;
        let artifact =
            payload::target_dir(root.path()).join("x86_64-unknown-a9n/release/sample_binary");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(artifact, "native-payload").unwrap();
        (root, args)
    }

    #[test]
    fn packages_all_nested_hidden_and_data_payloads_deterministically() {
        let (root, mut args) = fixture();
        let image = fs::read(create(root.path(), &args).unwrap()).unwrap();
        for contents in [
            b"guest-executable".as_slice(),
            b"hidden-payload",
            b"game-data-payload",
            b"native-payload",
            b"http-html-fixture",
            b"http-css-fixture",
            b"theme-payload",
            b"vt100|Nanami VT100-compatible terminal\0",
            b"nanami-256color|Nanami color terminal\0",
        ] {
            assert!(image.windows(contents.len()).any(|w| w == contents));
        }
        assert_eq!(image.len(), 2 * 1024 * 1024);
        args.rootfs = Some("second.img".into());
        assert_eq!(
            image,
            fs::read(create(root.path(), &args).unwrap()).unwrap()
        );
    }

    #[test]
    fn streamed_images_match_memory_including_group_boundaries_and_padding() {
        use std::io::{Read, Seek};
        for block_size in [1024, 2048, 4096] {
            let prepare = || {
                let mut fs = ImageBuilder::with_block_size(16 * 1024 * 1024, block_size).unwrap();
                fs.add_file("/small", 0o600, b"unaligned".to_vec()).unwrap();
                // Cross a block group at 1 KiB and double-indirect blocks at every size.
                fs.add_file("/large", 0o755, vec![0x5a; 9 * 1024 * 1024 + 7])
                    .unwrap();
                fs.add_file("/empty", 0o644, Vec::new()).unwrap();
                fs
            };
            let mut file = tempfile::tempfile().unwrap();
            prepare().write_file(&mut file).unwrap();
            assert!(prepare().write_file(&mut file).is_err());
            let mut actual = Vec::new();
            file.rewind().unwrap();
            file.read_to_end(&mut actual).unwrap();
            assert_eq!(actual.len(), 16 * 1024 * 1024);
            assert!(
                actual == prepare().build().unwrap(),
                "{block_size}-byte blocks"
            );
        }
    }

    #[test]
    fn out_of_space_during_streaming_preserves_the_old_image() {
        let (root, mut args) = fixture();
        let out = root.path().join("fixture.img");
        fs::write(&out, b"original").unwrap();
        args.rebuild_rootfs = true;
        fs::write(
            root.path().join("shared-linux/large"),
            vec![1; 2 * 1024 * 1024],
        )
        .unwrap();
        let error = create(root.path(), &args).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::StorageFull
        );
        assert_eq!(fs::read(out).unwrap(), b"original");
    }

    #[test]
    fn existing_images_require_explicit_replacement_and_errors_preserve_them() {
        let (root, mut args) = fixture();
        let out = root.path().join("fixture.img");
        fs::write(&out, b"saved guest data").unwrap();
        assert!(create(root.path(), &args).is_err());
        assert_eq!(fs::read(&out).unwrap(), b"saved guest data");
        args.rebuild_rootfs = true;
        // Explicit single-file payloads still use the legacy /bin location.
        fs::write(root.path().join("shared-linux/game"), b"duplicate").unwrap();
        args.linux_bin = vec![
            root.path().join("shared-linux/game"),
            root.path().join("shared-linux/nested/game.elf"),
        ];
        assert!(create(root.path(), &args).is_err());
        assert_eq!(fs::read(&out).unwrap(), b"saved guest data");
    }

    #[test]
    fn overlay_conflicts_fail_without_creating_an_image() {
        let (root, mut args) = fixture();
        fs::create_dir_all(root.path().join("overlay/opt/nanami/nested")).unwrap();
        fs::write(
            root.path().join("overlay/opt/nanami/nested/game.elf"),
            b"collision",
        )
        .unwrap();
        args.linux_rootfs_dir = Some("overlay".into());
        assert!(create(root.path(), &args).is_err());
        assert!(!root.path().join("fixture.img").exists());
    }

    #[test]
    #[cfg(unix)]
    fn overlay_preserves_absolute_and_dangling_links_without_following_host_paths() {
        use std::os::unix::fs::symlink;
        let (root, mut args) = fixture();
        let overlay = root.path().join("overlay");
        fs::create_dir_all(overlay.join("lib")).unwrap();
        symlink("/lib/ld-linux-x86-64.so.2", overlay.join("interpreter")).unwrap();
        symlink("../missing", overlay.join("lib/dangling")).unwrap();
        args.linux_rootfs_dir = Some(overlay);
        let image = fs::read(create(root.path(), &args).unwrap()).unwrap();
        for text in [b"/lib/ld-linux-x86-64.so.2".as_slice(), b"../missing"] {
            assert!(image.windows(text.len()).any(|window| window == text));
        }
    }

    #[test]
    fn busybox_supplies_sh_without_replacing_explicit_shells() {
        let mut builder = ImageBuilder::new(2 * 1024 * 1024).unwrap();
        for path in [
            "/alter",
            "/alter/linux",
            "/alter/linux/bin",
            "/alter/linux/usr",
            "/alter/linux/usr/bin",
        ] {
            builder.add_directory(path, 0o755).unwrap();
        }
        install_busybox_shell(&mut builder).unwrap();
        assert!(!builder.contains("/alter/linux/bin/sh"));
        builder
            .add_file("/alter/linux/bin/busybox", 0o755, b"busybox".to_vec())
            .unwrap();
        builder
            .add_file("/alter/linux/bin/sh", 0o755, b"explicit-shell".to_vec())
            .unwrap();
        install_busybox_shell(&mut builder).unwrap();
        install_busybox_shell(&mut builder).unwrap();
        assert!(builder.contains("/alter/linux/usr/bin/sh"));
        let image = builder.build().unwrap();
        assert!(image
            .windows(b"explicit-shell".len())
            .any(|w| w == b"explicit-shell"));
    }

    #[test]
    fn shared_freebsd_defaults_to_its_own_tree_and_can_be_disabled() {
        let (root, mut args) = fixture();
        fs::create_dir_all(root.path().join("shared-freebsd/lib")).unwrap();
        fs::write(
            root.path().join("shared-freebsd/lib/crt1.o"),
            b"freebsd-crt",
        )
        .unwrap();
        let image = fs::read(create(root.path(), &args).unwrap()).unwrap();
        assert!(image.windows(11).any(|bytes| bytes == b"freebsd-crt"));
        args.no_freebsd_bins = true;
        args.rootfs = Some("without-freebsd.img".into());
        let image = fs::read(create(root.path(), &args).unwrap()).unwrap();
        assert!(!image.windows(11).any(|bytes| bytes == b"freebsd-crt"));
    }

    #[test]
    fn shared_trees_preserve_names_empty_directories_permissions_and_guest_links() {
        let (root, args) = fixture();
        let source = root.path().join("shared-linux");
        fs::create_dir_all(source.join("out/lib/empty")).unwrap();
        fs::write(source.join("out/lib/crt1.o"), b"crt").unwrap();
        fs::write(source.join("out/lib/game.elf"), b"another-game").unwrap();
        let mut builder = ImageBuilder::new(2 * 1024 * 1024).unwrap();
        for path in ["/opt", "/opt/nanami"] {
            builder.add_directory(path, 0o755).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::{fs::symlink, fs::PermissionsExt};
            fs::set_permissions(
                source.join("out/lib/crt1.o"),
                fs::Permissions::from_mode(0o640),
            )
            .unwrap();
            symlink("crt1.o", source.join("out/lib/alias.o")).unwrap();
            symlink("/lib/libc.so.6", source.join("absolute")).unwrap();
            symlink("../missing", source.join("dangling")).unwrap();
            symlink(".", source.join("loop")).unwrap();
            assert_eq!(
                permissions(&source.join("out/lib/crt1.o"), 0o644).unwrap(),
                0o640
            );
        }
        overlay_tree(&mut builder, &source, "/opt/nanami", &args).unwrap();
        for path in [
            "nested/game.elf",
            "out/lib/game.elf",
            "out/lib/crt1.o",
            "out/lib/empty",
            ".hidden",
        ] {
            assert!(builder.contains(&format!("/opt/nanami/{path}")));
        }
        assert!(!builder.contains("/opt/nanami/game"));
        assert!(builder.is_directory("/opt/nanami/out/lib/empty"));
        #[cfg(unix)]
        for path in ["absolute", "dangling", "loop", "out/lib/alias.o"] {
            assert!(builder.contains(&format!("/opt/nanami/{path}")));
        }
    }

    #[test]
    fn missing_optional_shared_trees_are_empty_but_explicit_missing_paths_fail() {
        let (root, mut args) = fixture();
        args.no_linux_bins = true;
        assert!(create(root.path(), &args).is_ok());
        args.rootfs = Some("explicit.img".into());
        args.freebsd_bin_dir = Some(root.path().join("missing"));
        assert!(create(root.path(), &args).is_err());
        assert!(!root.path().join("explicit.img").exists());
    }

    #[test]
    fn shared_busybox_supplies_the_standard_shell_paths() {
        for busybox in [
            "/alter/linux/opt/nanami/busybox",
            "/alter/linux/opt/nanami/bin/busybox",
        ] {
            let mut builder = ImageBuilder::new(2 * 1024 * 1024).unwrap();
            for path in [
                "/alter",
                "/alter/linux",
                "/alter/linux/bin",
                "/alter/linux/usr",
                "/alter/linux/usr/bin",
                "/alter/linux/opt",
                "/alter/linux/opt/nanami",
                "/alter/linux/opt/nanami/bin",
            ] {
                builder.add_directory(path, 0o755).unwrap();
            }
            builder
                .add_file(busybox, 0o755, b"shared-busybox".to_vec())
                .unwrap();
            install_busybox_shell(&mut builder).unwrap();
            assert!(builder.contains("/alter/linux/bin/sh"));
            assert!(builder.contains("/alter/linux/usr/bin/sh"));
        }
    }
}
