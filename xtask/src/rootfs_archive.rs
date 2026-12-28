//! Import tar entries into ext2 without extracting Linux names on the host FS.
use crate::{cli::Common, payload};
use anyhow::{ensure, Context, Result};
use ext2_image::ImageBuilder;
use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
};

fn guest_path(prefix: &str, path: &Path) -> Result<String> {
    let mut result = prefix.to_owned();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                result.push('/');
                result.push_str(name.to_str().context("non-UTF8 tar pathname")?);
            }
            _ => anyhow::bail!("unsafe tar pathname: {}", path.display()),
        }
    }
    Ok(result)
}

fn parents(
    builder: &mut ImageBuilder,
    path: &str,
    implicit: &mut std::collections::BTreeSet<String>,
) -> Result<()> {
    for (index, byte) in path.bytes().enumerate().skip(1) {
        if byte != b'/' {
            continue;
        }
        let parent = &path[..index];
        if !builder.contains(parent) {
            builder.add_directory(parent, 0o755)?;
            implicit.insert(parent.to_owned());
        }
        ensure!(
            builder.is_directory(parent),
            "tar parent is not a directory: {parent}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn args() -> Common {
        let crate::cli::Task::Rootfs(args) = crate::cli::Cli::try_parse_from(["xtask", "rootfs"])
            .unwrap()
            .task
        else {
            panic!()
        };
        args
    }

    fn append(archive: &mut tar::Builder<File>, path: &str, link: Option<(tar::EntryType, &str)>) {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(0);
        if let Some((kind, target)) = link {
            header.set_entry_type(kind);
            header.set_link_name(target).unwrap();
        }
        header.set_cksum();
        archive.append_data(&mut header, path, &[][..]).unwrap();
    }

    #[test]
    fn case_distinct_names_and_forward_hardlinks_import_without_host_extraction() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("overlay.tar");
        let mut archive = tar::Builder::new(File::create(&source).unwrap());
        append(
            &mut archive,
            "bin/alias",
            Some((tar::EntryType::Link, "bin/thunar")),
        );
        append(
            &mut archive,
            "bin/Thunar",
            Some((tar::EntryType::Symlink, "thunar")),
        );
        append(&mut archive, "bin/thunar", None);
        archive.finish().unwrap();
        let mut builder = ImageBuilder::new(1024 * 1024).unwrap();
        overlay(&mut builder, &source, "/guest", &args()).unwrap();
        for path in ["/guest/bin/alias", "/guest/bin/Thunar", "/guest/bin/thunar"] {
            assert!(builder.contains(path));
        }
        assert!(builder.is_directory("/guest/bin"));
        builder.build().unwrap();
    }

    #[test]
    fn numeric_owner_import_is_explicit_and_confined_to_new_inodes() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("owners.tar");
        let mut archive = tar::Builder::new(File::create(&source).unwrap());
        for (name, kind) in [
            ("home/f", tar::EntryType::Regular),
            ("home", tar::EntryType::Directory),
            ("shared", tar::EntryType::Directory),
            ("link", tar::EntryType::Symlink),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_uid(70001);
            header.set_gid(80002);
            header.set_mode(if kind.is_dir() { 0o700 } else { 0o755 });
            header.set_size(0);
            if kind.is_symlink() {
                header.set_link_name("home/f").unwrap();
            }
            archive.append_data(&mut header, name, &[][..]).unwrap();
        }
        archive.finish().unwrap();
        let new_image = || {
            let mut image = ImageBuilder::new(1024 * 1024).unwrap();
            image.add_directory("/guest", 0o755).unwrap();
            image.add_directory("/guest/shared", 0o755).unwrap();
            image
        };
        for keep in [false, true] {
            let mut options = args();
            options.linux_rootfs_tar_owners = keep;
            let mut actual = new_image();
            overlay(&mut actual, &source, "/guest", &options).unwrap();
            let mut expected = new_image();
            expected
                .add_directory("/guest/home", if keep { 0o700 } else { 0o755 })
                .unwrap();
            expected
                .add_file("/guest/home/f", 0o755, Vec::new())
                .unwrap();
            expected.add_symlink("/guest/link", "home/f").unwrap();
            if keep {
                for name in ["/guest/home", "/guest/home/f", "/guest/link"] {
                    expected.set_owner(name, 70001, 80002).unwrap();
                }
            }
            assert!(expected.build().unwrap() == actual.build().unwrap());
        }
    }

    #[test]
    fn escaping_paths_and_link_cycles_are_rejected() {
        for path in ["../escape", "/absolute", "bin/../../escape"] {
            assert!(guest_path("/guest", Path::new(path)).is_err());
        }
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("cycle.tar");
        let mut archive = tar::Builder::new(File::create(&source).unwrap());
        append(&mut archive, "a", Some((tar::EntryType::Link, "b")));
        append(&mut archive, "b", Some((tar::EntryType::Link, "a")));
        archive.finish().unwrap();
        let mut builder = ImageBuilder::new(1024 * 1024).unwrap();
        assert!(overlay(&mut builder, &source, "/guest", &args()).is_err());
    }

    #[test]
    fn a_symlink_cannot_be_used_as_an_archive_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("symlink.tar");
        let mut archive = tar::Builder::new(File::create(&source).unwrap());
        append(
            &mut archive,
            "directory",
            Some((tar::EntryType::Symlink, "/tmp")),
        );
        append(&mut archive, "directory/file", None);
        archive.finish().unwrap();
        let mut builder = ImageBuilder::new(1024 * 1024).unwrap();
        assert!(overlay(&mut builder, &source, "/guest", &args()).is_err());
    }
}

pub(super) fn overlay(
    builder: &mut ImageBuilder,
    source: &Path,
    prefix: &str,
    args: &Common,
) -> Result<()> {
    let mut archive = tar::Archive::new(File::open(source)?);
    let mut symlinks = Vec::new();
    let mut hardlinks = Vec::new();
    let mut implicit = std::collections::BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        let path = guest_path(prefix, &name)?;
        if path == prefix {
            continue;
        }
        parents(builder, &path, &mut implicit)?;
        let (uid, gid) = if args.linux_rootfs_tar_owners {
            (
                u32::try_from(entry.header().uid()?).context("tar uid exceeds 32 bits")?,
                u32::try_from(entry.header().gid()?).context("tar gid exceeds 32 bits")?,
            )
        } else {
            (0, 0)
        };
        let kind = entry.header().entry_type();
        let mode = (entry.header().mode()? & 0o7777) as u16;
        if kind.is_dir() {
            if !builder.contains(&path) {
                builder.add_directory(&path, mode)?;
                builder.set_owner(&path, uid, gid)?;
            } else if args.linux_rootfs_tar_owners && implicit.remove(&path) {
                // A directory header may follow its children. An existing
                // directory outside this overlay keeps its original owner.
                builder.set_directory_mode(&path, mode)?;
                builder.set_owner(&path, uid, gid)?;
            }
            ensure!(
                builder.is_directory(&path),
                "tar directory collides with file: {path}"
            );
        } else if kind.is_file() {
            ensure!(
                entry.size() <= builder.max_file_bytes() as u64,
                "tar file is too large: {path}"
            );
            let mut data = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut data)?;
            payload::validate_elf(&data, args.arch, &name)?;
            builder.add_file(&path, mode, data)?;
            builder.set_owner(&path, uid, gid)?;
        } else if kind.is_symlink() {
            let target = entry
                .link_name()?
                .context("tar symlink has no target")?
                .into_owned();
            symlinks.push((path, target, uid, gid));
        } else if kind.is_hard_link() {
            let target = entry
                .link_name()?
                .context("tar hardlink has no target")?
                .into_owned();
            hardlinks.push((path, guest_path(prefix, &target)?));
        } else {
            anyhow::bail!("unsupported tar entry type: {}", name.display());
        }
    }
    // Resolve forward hardlinks without following guest symlinks on the host.
    while !hardlinks.is_empty() {
        let mut pending = Vec::new();
        let previous = hardlinks.len();
        for (path, target) in hardlinks {
            if builder.contains(&target) {
                builder.add_hard_link(&path, &target)?;
            } else {
                pending.push((path, target));
            }
        }
        ensure!(
            pending.len() < previous,
            "tar hardlink has a missing or cyclic target"
        );
        hardlinks = pending;
    }
    for (path, target, uid, gid) in symlinks {
        builder.add_symlink(
            &path,
            target.to_str().context("non-UTF8 tar symlink target")?,
        )?;
        builder.set_owner(&path, uid, gid)?;
    }
    Ok(())
}
