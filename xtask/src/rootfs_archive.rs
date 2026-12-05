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

fn parents(builder: &mut ImageBuilder, path: &str) -> Result<()> {
    for (index, byte) in path.bytes().enumerate().skip(1) {
        if byte != b'/' {
            continue;
        }
        let parent = &path[..index];
        if !builder.contains(parent) {
            builder.add_directory(parent, 0o755)?;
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
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        let path = guest_path(prefix, &name)?;
        if path == prefix {
            continue;
        }
        parents(builder, &path)?;
        let kind = entry.header().entry_type();
        let mode = (entry.header().mode()? & 0o7777) as u16;
        if kind.is_dir() {
            if !builder.contains(&path) {
                builder.add_directory(&path, mode)?;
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
        } else if kind.is_symlink() {
            let target = entry
                .link_name()?
                .context("tar symlink has no target")?
                .into_owned();
            symlinks.push((path, target));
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
    for (path, target) in symlinks {
        builder.add_symlink(
            &path,
            target.to_str().context("non-UTF8 tar symlink target")?,
        )?;
    }
    Ok(())
}
