use super::*;
use super::link_target::read_link;
use super::directory_parent::read_parent_name;
use alloc::vec::Vec;
use nanami_client::vfs::*;
use path_walk::{Error, Filesystem, Kind, Node};

#[path = "namespace_disk.rs"]
mod disk;
use disk::kind;

fn path_stat(inode: Ext2Inode, number: u32, block_size: usize) -> PathStat {
    PathStat {
        metadata: PathMetadata {
            inode: number as Word,
            size: inode.size as Word,
            mode: inode.mode as Word,
            file_type: file_kind(inode.mode),
            links_count: inode.links_count as Word,
        },
        attributes: inode.attributes(number, block_size),
    }
}

fn input(session: ClientSession, offset: Word, bytes: Word) -> Result<Vec<u8>, Error> {
    if bytes > path_walk::PATH_MAX
        || offset
            .checked_add(bytes)
            .is_none_or(|end| end > session.shm_size)
    {
        return Err(Error::Invalid);
    }
    Ok(
        unsafe { core::slice::from_raw_parts((session.shm_local + offset) as *const u8, bytes) }
            .to_vec(),
    )
}

fn output(session: ClientSession, request: PathRequest, bytes: &[u8]) -> Result<Word, Error> {
    let count = bytes.len().min(request.output_bytes);
    if request
        .output_offset
        .checked_add(count)
        .is_none_or(|end| end > session.shm_size)
    {
        return Err(Error::Invalid);
    }
    unsafe {
        ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            (session.shm_local + request.output_offset) as *mut u8,
            count,
        );
    }
    Ok(count)
}

/// Resolve both names in this dispatch. Renames remove an entry, whereas
/// links only require search access on the source ancestors.
fn mutate_pair(
    runtime: &mut Ext2Runtime, root: u32, old: &[u8], new: &[u8], caller: PathCredentials,
    operation: Word, follow: bool,
) -> Result<(), Error> {
    for path in [old, new] {
        if !path.starts_with(b"/")
            || matches!(path.rsplit(|&b| b == b'/').next(), None | Some(b"" | b"." | b".."))
        {
            return Err(Error::Invalid);
        }
    }
    let (from, source) = disk::resolve_for(runtime, root, root, old, follow, false, true, false, caller)?;
    let node = from.node.ok_or(Error::Missing)?;
    let (to, target) = disk::resolve_for(runtime, root, root, new, false, true, true, false, caller)?;
    if operation != VFS_PATH_RENAME && to.node.is_some() { return Err(Error::Exists); }
    if operation == VFS_PATH_LINK && node.inode == root { return Err(Error::Permission); }
    if from.name.is_empty() || to.name.is_empty() || node.inode == root
        || to.node.is_some_and(|dst| dst.inode == root)
    {
        return Err(Error::Invalid);
    }
    let load = |runtime: &mut Ext2Runtime, ino| read_inode(runtime, ino).map_err(|_| Error::Io);
    let source = source.map_or_else(|| load(runtime, node.inode), Ok)?;
    let owner = |inode: Ext2Inode| PathCredentials { uid: inode.uid, gid: inode.gid };
    if operation == VFS_PATH_LINK {
        let parent = load(runtime, to.parent)?;
        super::rooted_access::check_link(caller, parent.mode, owner(parent),
            kind(source), source.mode, owner(source))?;
        writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
        return link_inode(runtime, node.inode, to.parent, to.name.as_ptr(), to.name.len())
            .map_err(|_| Error::Io);
    }
    let directory = kind(source) == Kind::Directory;
    let old_parent = load(runtime, from.parent)?;
    let new_parent = if from.parent == to.parent { old_parent } else { load(runtime, to.parent)? };
    super::rooted_access::check_removal(caller, old_parent.mode, owner(old_parent),
        source.uid, kind(source), directory)?;
    if let Some(dst) = to.node {
        let target = target.map_or_else(|| load(runtime, dst.inode), Ok)?;
        super::rooted_access::check_removal(caller, new_parent.mode, owner(new_parent),
            target.uid, kind(target), directory)?;
    } else if !caller.allows(new_parent.mode, new_parent.uid, new_parent.gid, 3) {
        return Err(Error::Access);
    }
    // Moving a directory across parents also changes the directory's "..".
    if directory && from.parent != to.parent && !caller.allows(source.mode, source.uid, source.gid, 2) {
        return Err(Error::Access);
    }
    writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
    rename_node(runtime, from.parent, from.name.as_ptr(), from.name.len(),
        to.parent, to.name.as_ptr(), to.name.len(), Some((node.inode, to.node.map(|dst| dst.inode))))
        .map_err(|status| match status {
            VFS_RESPONSE_NOT_DIRECTORY => Error::NotDirectory,
            VFS_RESPONSE_IS_DIRECTORY => Error::IsDirectory,
            VFS_RESPONSE_NOT_EMPTY => Error::NotEmpty,
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR => Error::Missing,
            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION => Error::Invalid,
            _ => Error::Io,
        })
}

pub(super) fn handle(message: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let result = (|| {
        let session = find_session(runtime, message.identifier).ok_or(Error::Invalid)?;
        let bytes = core::mem::size_of::<PathRequest>();
        if message
            .arg0
            .checked_add(bytes)
            .is_none_or(|end| end > session.shm_size)
        {
            return Err(Error::Invalid);
        }
        let mut request = unsafe {
            ptr::read_unaligned((session.shm_local + message.arg0) as *const PathRequest)
        };
        let cursor = message.code == VFS_REQUEST_OPEN_ROOTED_CURSOR_GRANTED;
        let granted = cursor || message.code == VFS_REQUEST_OPEN_ROOTED_GRANTED;
        let delegate = if granted { request.flags >> VFS_DELEGATE_ID_SHIFT } else { 0 };
        if granted {
            if request.operation != VFS_PATH_OPEN_READONLY { return Err(Error::Invalid); }
            request.flags &= VFS_DELEGATE_VALUE_MASK;
        }
        if request.operation == VFS_PATH_OPEN_EXECUTABLE && request.flags & VFS_PATH_WITH_CREDENTIALS == 0 {
            return Err(Error::Invalid);
        }
        let credentials = if request.flags & VFS_PATH_WITH_CREDENTIALS != 0 {
            request.flags &= !VFS_PATH_WITH_CREDENTIALS;
            let offset = PathCredentials::offset(message.arg0, session.shm_size).ok_or(Error::Invalid)?;
            unsafe { ptr::read_unaligned((session.shm_local + offset) as *const PathCredentials) }
        } else { PathCredentials::default() };
        // Creation uses the resolved parent's current write/search rights.
        // Attribute changes check the current inode owner in set_attributes.
        if credentials.uid != 0 && !matches!(request.operation,
            VFS_PATH_RESOLVE | VFS_PATH_OPEN_READONLY | VFS_PATH_READLINK | VFS_PATH_STAT
            | VFS_PATH_MKDIR | VFS_PATH_CREATE_FILE | VFS_PATH_OPEN_RDWR | VFS_PATH_OPEN_WRONLY
            | VFS_PATH_OPEN_RDONLY | VFS_PATH_OPEN_EXECUTABLE | VFS_PATH_SYMLINK | VFS_PATH_CREATE_SOCKET
            | VFS_PATH_UNLINK | VFS_PATH_RMDIR | VFS_PATH_RENAME | VFS_PATH_RENAME_NOREPLACE | VFS_PATH_LINK
            | VFS_PATH_CHMOD | VFS_PATH_CHOWN | VFS_PATH_HANDLE_NAME)
        {
            return Err(Error::Access);
        }
        let access = PathCreate::existing_access(request.operation, request.flags);
        let truncate = access.is_some() && request.flags & VFS_PATH_TRUNCATE != 0;
        let image_stat = PathImageStat::requested(&request);
        let creation = if request.operation == VFS_PATH_MKDIR || PathCreate::opens_file(request.operation) {
            if request.output_bytes != 0 && (!image_stat || request.output_offset
                .checked_add(request.output_bytes).is_none_or(|end| end > session.shm_size))
            {
                return Err(Error::Invalid);
            }
            let value = super::path_input::word(session.shm_local, session.shm_size,
                request.target_offset, request.target_bytes)?;
            Some(PathCreate::from_request(request.operation, request.flags, value)
                .ok_or(Error::Invalid)?)
        } else { None };
        if truncate { request.flags &= !VFS_PATH_TRUNCATE; }
        if request.flags
            & !(VFS_PATH_FOLLOW_FINAL | VFS_PATH_ALLOW_MISSING | VFS_PATH_WITH_METADATA | VFS_PATH_WITH_ATTRIBUTES)
            != 0
            || (request.flags & VFS_PATH_WITH_ATTRIBUTES != 0
                && request.flags & VFS_PATH_WITH_METADATA == 0)
            || (request.flags & VFS_PATH_WITH_METADATA != 0
                && request.operation != VFS_PATH_RESOLVE
                && !(request.operation == VFS_PATH_OPEN_READONLY
                    && request.flags & VFS_PATH_WITH_ATTRIBUTES != 0))
        {
            return Err(Error::Invalid);
        }
        let root = canonical_path::resolve_root(runtime, session, request.root_offset, request.root_bytes)?;
        let mut path_storage = [0u8; 256];
        let path = super::path_input::path(session.shm_local, session.shm_size,
            request.path_offset, request.path_bytes, &mut path_storage)?;
        if request.operation == VFS_PATH_HANDLE_NAME {
            if &path[..] != b"." || request.flags != 0 || request.target_bytes != 0 {
                return Err(Error::Invalid);
            }
            let handle = runtime.handles.get(request.directory)
                .filter(|file| file.active && file.owner_pid == message.identifier)
                .ok_or(Error::Invalid)?;
            let inode = handle.inode;
            let (parent, name) = if handle.mode & EXT2_S_IFMT == EXT2_S_IFDIR {
                (inode, b".".to_vec())
            } else {
                runtime.watches.linked_name(request.directory).ok_or(Error::Missing)?
            };
            // Rebuild the ancestry in this dispatch. The walk rejects a
            // subtree moved outside root. Verify the leaf without following
            // symlinks and without accepting an old cache entry.
            let (resolved, _) = disk::resolve_for(runtime, root, parent, &name,
                false, false, false, false, credentials)?;
            if !resolved.node.is_some_and(|node| node.inode == inode) {
                return Err(Error::Missing);
            }
            return Ok((output(session, request, &resolved.path)?, 0));
        }
        let start = if path.first() == Some(&b'/') || request.directory == VFS_PATH_DIRECTORY_ROOT {
            root
        } else {
            let handle = runtime
                .handles
                .get(request.directory)
                .filter(|handle| handle.active && handle.owner_pid == message.identifier)
                .ok_or(Error::Invalid)?;
            if handle.mode & EXT2_S_IFMT != EXT2_S_IFDIR {
                return Err(Error::NotDirectory);
            }
            handle.inode
        };
        if matches!(request.operation, VFS_PATH_RENAME | VFS_PATH_RENAME_NOREPLACE | VFS_PATH_LINK) {
            let follow = request.operation == VFS_PATH_LINK && request.flags == VFS_PATH_FOLLOW_FINAL;
            if (!follow && request.flags != 0) || request.directory != VFS_PATH_DIRECTORY_ROOT || request.output_bytes != 0 {
                return Err(Error::Invalid);
            }
            let mut target_storage = [0; 256];
            let target = super::path_input::path(session.shm_local, session.shm_size,
                request.target_offset, request.target_bytes, &mut target_storage)?;
            mutate_pair(runtime, root, &path, &target, credentials, request.operation, follow)?;
            return Ok((0, 0));
        }
        let remove = matches!(request.operation, VFS_PATH_UNLINK | VFS_PATH_RMDIR);
        if remove && (request.flags != 0 || request.target_bytes != 0 || request.output_bytes != 0
            || matches!(path.rsplit(|&b| b == b'/').next(), None | Some(b"" | b"." | b"..")))
        {
            return Err(Error::Invalid);
        }
        let follow = request.operation != VFS_PATH_READLINK
            && request.operation != VFS_PATH_SYMLINK
            && request.flags & VFS_PATH_FOLLOW_FINAL != 0;
        let creating = if access.is_some() {
            request.flags & VFS_PATH_ALLOW_MISSING != 0
        } else {
            creation.is_some() || request.operation == VFS_PATH_SYMLINK
        };
        let allow_missing = creating
            || (matches!(request.operation, VFS_PATH_RESOLVE | VFS_PATH_OPEN_READONLY)
                && request.flags & VFS_PATH_ALLOW_MISSING != 0);
        // Mutations need the exact leaf retained across disk I/O.
        let cacheable = matches!(request.operation,
            VFS_PATH_RESOLVE | VFS_PATH_OPEN_READONLY | VFS_PATH_OPEN_EXECUTABLE
            | VFS_PATH_READLINK | VFS_PATH_STAT);
        let (resolved, inode) = disk::resolve_for(runtime, root, start, &path, follow,
            allow_missing, creating || remove, cacheable, credentials)?;
        if remove {
            let node = resolved.node.ok_or(Error::Missing)?;
            if node.inode == root || resolved.name.is_empty() { return Err(Error::Invalid); }
            let parent = read_inode(runtime, resolved.parent).map_err(|_| Error::Io)?;
            let child = inode.map_or_else(|| read_inode(runtime, node.inode).map_err(|_| Error::Io), Ok)?;
            super::rooted_access::check_removal(
                credentials, parent.mode, PathCredentials { uid: parent.uid, gid: parent.gid },
                child.uid, kind(child), request.operation == VFS_PATH_RMDIR,
            )?;
            writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
            // The resolved name is server-owned. Recheck the directory
            // entry's inode at the point where the block will be changed.
            remove_node(runtime, resolved.parent, resolved.name.as_ptr(), resolved.name.len(),
                Some(node.inode)).map_err(|status| match status {
                    VFS_RESPONSE_NOT_EMPTY => Error::NotEmpty,
                    nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR => Error::Missing,
                    _ => Error::Io,
                })?;
            return Ok((0, 0));
        }
        if let (Some(required), Some(node)) = (access, resolved.node) {
            let file = inode.map_or_else(|| read_inode(runtime, node.inode).map_err(|_| Error::Io), Ok)?;
            let options = creation.ok_or(Error::Invalid)?;
            let opened = open_existing(runtime, message.identifier, &resolved, file, credentials,
                required, options.writable, truncate)?;
            if image_stat {
                // Match FSTAT_INCLUDE_VERSION, including the no-cache result
                // for mapped pages. No second walk or stat IPC is needed.
                let handle = runtime.handles[opened.0];
                let info = PathImageStat {
                    identity: file_io::versioned_file_identity(runtime, handle),
                    size: handle.size as Word,
                    mode: file.mode as Word,
                    owner: PathCredentials { uid: file.uid, gid: file.gid },
                };
                unsafe {
                    ptr::write_unaligned((session.shm_local + request.output_offset) as *mut PathImageStat, info);
                }
            }
            return Ok(opened);
        }
        if creating {
            if resolved.node.is_some() { return Err(Error::Exists); }
            if resolved.name.is_empty() { return Err(Error::Invalid); }
            let parent = read_inode(runtime, resolved.parent).map_err(|_| Error::Io)?;
            let directory = request.operation == VFS_PATH_MKDIR;
            let (owner, mode) = super::rooted_access::permissions(
                credentials, parent.mode, PathCredentials { uid: parent.uid, gid: parent.gid },
                creation.map_or(0o777, |options| options.mode), directory,
            )?;
            writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
            if let Some(options) = creation {
                // Reserve capacity before creation. No other dispatch may
                // allocate this slot while the child is being published.
                if !directory && vacant_handle(runtime).is_none() { return Err(Error::NoSpace); }
                let file_type = match request.operation {
                    VFS_PATH_MKDIR => EXT2_S_IFDIR,
                    VFS_PATH_CREATE_SOCKET => EXT2_S_IFSOCK,
                    _ => EXT2_S_IFREG,
                };
                let (number, inode) = create_node_as(
                    runtime, resolved.parent, resolved.name.as_ptr(), resolved.name.len(),
                    file_type, mode, owner,
                ).map_err(|_| Error::Io)?;
                if directory { return Ok((0, 0)); }
                let handle = alloc_handle(runtime, message.identifier, number, inode)
                    .ok_or(Error::Io)?;
                if file_type == EXT2_S_IFSOCK {
                    // bind pins the node but does not open it for content I/O.
                    return Ok((handle, number as Word));
                }
                super::watch::opened(runtime, handle, resolved.parent, &resolved.name, options.writable);
                return Ok((handle, VFS_FILE_TYPE_REGULAR));
            }
            return create_symlink(runtime, session, request, &resolved, owner);
        }
        let load_inode = |runtime: &mut Ext2Runtime, number| {
            inode.map_or_else(|| read_inode(runtime, number).map_err(|_| Error::Io), Ok)
        };
        match request.operation {
            VFS_PATH_OPEN_READONLY => {
                let flags = super::path_input::word(session.shm_local, session.shm_size,
                    request.target_offset, request.target_bytes)?;
                let stat = request.flags & VFS_PATH_WITH_ATTRIBUTES != 0;
                let total = readonly_open::reply_size(resolved.path.len(), stat)?;
                if request.output_offset.checked_add(total)
                    .is_none_or(|end| end > session.shm_size)
                {
                    return Err(Error::TooLong);
                }
                let output = unsafe {
                    core::slice::from_raw_parts_mut(
                        (session.shm_local + request.output_offset) as *mut u8,
                        request.output_bytes.min(total),
                    )
                };
                let mut grant = 0;
                let result = readonly_open::complete(&resolved.path, resolved.node.map(|node| node.kind),
                    flags, stat, output, |metadata| {
                        let node = resolved.node.ok_or(Error::Missing)?;
                        let inode = load_inode(runtime, node.inode)?;
                        if !credentials.allows(inode.mode, inode.uid, inode.gid, 4) {
                            return Err(Error::Access);
                        }
                        let handle = alloc_handle(runtime, message.identifier, node.inode, inode);
                        if let Some(handle) = handle {
                            if let Some(out) = metadata {
                                *out = path_stat(inode, node.inode, runtime.block_size);
                            }
                            let name = resolved.path.rsplit(|byte| *byte == b'/').next().unwrap_or(&[]);
                            super::watch::opened(runtime, handle, resolved.parent, name, false);
                        }
                        if granted {
                            if let Some(handle) = handle {
                                grant = super::read_grants::issue(runtime, handle, message.identifier, delegate);
                                if cursor && grant != 0 {
                                    runtime.handles[handle].cursor = Some(0);
                                }
                            }
                        }
                        Ok(handle)
                    });
                result.map(|(bytes, kind)| (bytes, kind | (grant << VFS_OPEN_GRANT_TYPE_BITS)
                    | if cursor && grant != 0 { VFS_OPEN_CURSOR_TYPE_FLAG } else { 0 }))
            }
            VFS_PATH_RESOLVE => {
                let metadata_bytes = if request.flags & VFS_PATH_WITH_ATTRIBUTES != 0 {
                    core::mem::size_of::<PathStat>()
                } else if request.flags & VFS_PATH_WITH_METADATA != 0 {
                    core::mem::size_of::<PathMetadata>()
                } else {
                    0
                };
                if metadata_bytes + resolved.path.len() > request.output_bytes {
                    return Err(Error::TooLong);
                }
                let file_type = resolved.node.map_or(0, |node| match node.kind {
                    Kind::File => VFS_FILE_TYPE_REGULAR,
                    Kind::Directory => VFS_FILE_TYPE_DIRECTORY,
                    Kind::Symlink => VFS_FILE_TYPE_SYMLINK,
                    Kind::Socket => VFS_FILE_TYPE_SOCKET,
                });
                if metadata_bytes != 0 {
                    let metadata = match resolved.node {
                        Some(node) => {
                            let inode = load_inode(runtime, node.inode)?;
                            path_stat(inode, node.inode, runtime.block_size)
                        }
                        None => PathStat::default(),
                    };
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            &metadata as *const PathStat as *const u8,
                            metadata_bytes,
                        )
                    };
                    output(session, request, bytes)?;
                }
                let path_output = PathRequest {
                    output_offset: request.output_offset + metadata_bytes,
                    output_bytes: request.output_bytes - metadata_bytes,
                    ..request
                };
                Ok((
                    metadata_bytes + output(session, path_output, &resolved.path)?,
                    file_type,
                ))
            }
            VFS_PATH_READLINK => {
                let inode = resolved.node.ok_or(Error::Missing)?.inode;
                Ok((output(session, request, &read_link(runtime, inode)?)?, 0))
            }
            VFS_PATH_STAT => {
                let number = resolved.node.ok_or(Error::Missing)?.inode;
                let inode = load_inode(runtime, number)?;
                Ok((
                    number as Word,
                    (inode.size as Word) | (file_kind(inode.mode) << VFS_STAT_TYPE_SHIFT),
                ))
            }
            VFS_PATH_CHMOD | VFS_PATH_CHOWN => {
                let value = super::path_input::word(session.shm_local, session.shm_size,
                    request.target_offset, request.target_bytes)?;
                let number = resolved.node.ok_or(Error::Missing)?.inode;
                set_attributes(runtime, number, request.operation, value, credentials)?;
                let name = resolved.path.rsplit(|byte| *byte == b'/').next().unwrap_or(&[]);
                runtime.watches.emit(resolved.parent, nanami_client::vfs::watch::ATTRIB, 0, name);
                Ok((0, 0))
            }
            _ => Err(Error::Invalid),
        }
    })();
    match result {
        Ok((detail0, detail1)) => (nanami_runtime::OS_RESPONSE_OK, detail0, detail1),
        Err(error) => (VFS_PATH_RESPONSE_ERROR, error_code(error), 0),
    }
}

/// The resolved leaf, access check, optional truncate and handle publication
/// belong to a single dispatch. Never re-open the checked path by name.
fn open_existing(
    runtime: &mut Ext2Runtime, owner: Word, resolved: &path_walk::Resolved,
    mut inode: Ext2Inode, credentials: PathCredentials, required: u16, writable: bool, truncate: bool,
) -> Result<(Word, Word), Error> {
    let number = resolved.node.ok_or(Error::Missing)?.inode;
    match kind(inode) {
        Kind::Directory => return Err(Error::IsDirectory),
        Kind::Symlink => return Err(Error::Loop),
        Kind::Socket => return Err(Error::Unsupported),
        Kind::File if inode.mode & EXT2_S_IFMT != EXT2_S_IFREG => return Err(Error::Unsupported),
        Kind::File => {}
    }
    if !credentials.allows(inode.mode, inode.uid, inode.gid, required) { return Err(Error::Access); }
    if vacant_handle(runtime).is_none() { return Err(Error::NoSpace); }
    if writable || truncate {
        writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
    }
    if truncate {
        truncate::resize_inode(runtime, number, &mut inode, 0).map_err(|_| Error::Io)?;
    }
    let handle = alloc_handle(runtime, owner, number, inode).ok_or(Error::Io)?;
    let name = resolved.path.rsplit(|byte| *byte == b'/').next().unwrap_or(&[]);
    super::watch::opened(runtime, handle, resolved.parent, name, writable);
    if truncate { super::watch::file_event(runtime, handle, nanami_client::vfs::watch::MODIFY); }
    Ok((handle, VFS_FILE_TYPE_REGULAR))
}

fn create_symlink(
    runtime: &mut Ext2Runtime, session: ClientSession, request: PathRequest,
    resolved: &path_walk::Resolved, owner: PathCredentials,
) -> Result<(Word, Word), Error> {
    let target = input(session, request.target_offset, request.target_bytes)?;
    if target.is_empty() || target.contains(&0) {
        return Err(Error::Invalid);
    }
    let (number, mut inode) = create_node_as(
        runtime,
        resolved.parent,
        resolved.name.as_ptr(),
        resolved.name.len(),
        EXT2_S_IFLNK,
        0o777, owner,
    )
    .map_err(|_| Error::Io)?;
    let result = if target.len() <= EXT2_INODE_BLOCK_POINTERS * 4 {
        for (index, byte) in target.iter().enumerate() {
            inode.block[index / 4] |= (*byte as u32) << ((index % 4) * 8);
        }
        inode.size = target.len() as u32;
        write_inode(runtime, number, inode).map_err(|_| Error::Io)
    } else {
        inode.sectors = 1; // Mark block-backed data while constructing the inode.
        let source = ClientSession {
            shm_local: target.as_ptr() as Word,
            shm_size: target.len(),
            ..session
        };
        write_file(runtime, source, &mut inode, number, 0, target.len(), 0)
            .map(|_| ())
            .map_err(|_| Error::Io)
    };
    if let Err(error) = result {
        let _ = write_inode(runtime, number, inode);
        let _ = remove_node(
            runtime,
            resolved.parent,
            resolved.name.as_ptr(),
            resolved.name.len(),
            Some(number),
        );
        return Err(error);
    }
    Ok((number as Word, 0))
}

fn set_attributes(
    runtime: &mut Ext2Runtime, number: u32, operation: Word, value: Word, caller: PathCredentials,
) -> Result<(), Error> {
    writeback::check_writable(runtime).map_err(|_| Error::ReadOnly)?;
    let mut inode = read_inode(runtime, number).map_err(|_| Error::Io)?;
    let owner = PathCredentials { uid: inode.uid, gid: inode.gid };
    match operation {
        VFS_PATH_CHMOD if value & !0o7777 == 0 => {
            if kind(inode) == Kind::Symlink { return Err(Error::Unsupported); }
            let mode = super::rooted_access::chmod(caller, owner, value as u16)?;
            inode.mode = (inode.mode & EXT2_S_IFMT) | mode;
        }
        VFS_PATH_CHOWN => {
            let ids = super::rooted_access::chown(caller, owner, PathCredentials::unpack(value))?;
            inode.uid = ids.uid;
            inode.gid = ids.gid;
            if inode.mode & EXT2_S_IFMT == EXT2_S_IFREG {
                inode.mode &= !0o4000;
                if inode.mode & 0o010 != 0 { inode.mode &= !0o2000; }
            }
        }
        _ => return Err(Error::Invalid),
    }
    // Metadata-only updates leave i_blocks and inline symlink bytes intact.
    // Publish through the usual inode and open-handle cache update.
    write_inode_accounted(runtime, number, inode).map_err(|_| Error::Io)?;
    runtime.watches.emit(number, nanami_client::vfs::watch::ATTRIB, 0, &[]);
    Ok(())
}

pub(super) fn handle_setattr(
    request: ServiceRequest,
    runtime: &mut Ext2Runtime,
) -> (Word, Word, Word) {
    let Some(handle) = runtime
        .handles
        .get(request.arg0)
        .copied()
        .filter(|handle| handle.active && handle.owner_pid == request.identifier)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let (operation, value, caller) = match request.code {
        VFS_REQUEST_FCHMOD => (VFS_PATH_CHMOD, request.arg1, PathCredentials::default()),
        VFS_REQUEST_FCHOWN => (VFS_PATH_CHOWN, request.arg1, PathCredentials::default()),
        VFS_REQUEST_FSETATTR_AS => (request.arg1, request.arg2, PathCredentials::unpack(request.arg3)),
        _ => return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    };
    match set_attributes(runtime, handle.inode, operation, value, caller) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (VFS_PATH_RESPONSE_ERROR, error_code(error), 0),
    }
}

pub(super) fn error_code(error: Error) -> Word {
    match error {
        Error::Invalid => VFS_PATH_ERROR_INVALID,
        Error::Missing => VFS_PATH_ERROR_MISSING,
        Error::NotDirectory => VFS_PATH_ERROR_NOT_DIRECTORY,
        Error::IsDirectory => VFS_PATH_ERROR_IS_DIRECTORY,
        Error::Loop => VFS_PATH_ERROR_LOOP,
        Error::TooLong => VFS_PATH_ERROR_TOO_LONG,
        Error::Exists => VFS_PATH_ERROR_EXISTS,
        Error::Io => VFS_PATH_ERROR_IO,
        Error::NoSpace => VFS_PATH_ERROR_NO_SPACE,
        Error::ReadOnly => VFS_PATH_ERROR_READ_ONLY,
        Error::Unsupported => VFS_PATH_ERROR_UNSUPPORTED,
        Error::Access => VFS_PATH_ERROR_ACCESS,
        Error::NotEmpty => VFS_PATH_ERROR_NOT_EMPTY,
        Error::Permission => VFS_PATH_ERROR_PERMISSION,
    }
}
