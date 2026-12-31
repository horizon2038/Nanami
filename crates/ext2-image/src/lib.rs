//! A deterministic ext2 revision-1 image builder. No host filesystem tools are
//! invoked. The image uses 1/2/4 KiB blocks, 128-byte inodes and classic block maps
//! (direct, single and double indirect), as supported by Nanami's ext2 server.
//! See <https://www.kernel.org/doc/html/latest/filesystems/ext4/overview.html>.

use std::collections::BTreeMap;
use std::io::{self, BufWriter, Cursor, Seek, SeekFrom, Write};

pub const BLOCK_SIZE: usize = 1024;
pub const MAX_FILE_BYTES: usize = (12 + 256 + 256 * 256) * BLOCK_SIZE;
const MAX_BLOCK_SIZE: usize = 4096;
const INODES_PER_GROUP: usize = 1024;
const INODE_SIZE: usize = 128;
const DIR: u16 = 0x4000;
const FILE: u16 = 0x8000;
const SYMLINK: u16 = 0xa000;

#[derive(Clone, Debug)]
enum Contents {
    Directory,
    File(Vec<u8>),
    Symlink(Vec<u8>),
}

#[derive(Clone, Debug)]
struct Node {
    inode: u32,
    parent: usize,
    mode: u16,
    uid: u32,
    gid: u32,
    links: u16,
    contents: Contents,
    entries: Vec<(String, usize)>,
}

/// Paths are guest paths using `/`, independent of the host's path separator.
/// Parents must exist. Existing entries, traversal and directory hard links are
/// rejected. Insertion order controls inode/data layout, making builds repeatable.
///
/// ```
/// let mut fs = ext2_image::ImageBuilder::new(8 * 1024 * 1024)?;
/// fs.add_directory("/bin", 0o755)?;
/// fs.add_file("/bin/hello", 0o755, b"payload".to_vec())?;
/// fs.add_hard_link("/bin/alias", "/bin/hello")?;
/// let bytes = fs.build()?;
/// assert_eq!(bytes.len(), 8 * 1024 * 1024);
/// # Ok::<(), std::io::Error>(())
/// ```
pub struct ImageBuilder {
    size: usize,
    block_size: usize,
    nodes: Vec<Node>,
    paths: BTreeMap<String, usize>,
    label: [u8; 16],
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

impl ImageBuilder {
    pub fn new(size_bytes: u64) -> io::Result<Self> {
        Self::with_block_size(size_bytes, BLOCK_SIZE)
    }

    pub fn with_block_size(size_bytes: u64, block_size: usize) -> io::Result<Self> {
        let size = usize::try_from(size_bytes).map_err(|_| invalid("image is too large"))?;
        if !matches!(block_size, 1024 | 2048 | MAX_BLOCK_SIZE) {
            return Err(invalid("block size must be 1024, 2048 or 4096"));
        }
        if size < 1024 * 1024 || size % block_size != 0 || size / block_size > u32::MAX as usize {
            return Err(invalid(
                "size must be at least 1 MiB and a multiple of the block size",
            ));
        }
        Ok(Self {
            size,
            block_size,
            nodes: vec![Node {
                inode: 2,
                parent: 0,
                mode: DIR | 0o755,
                uid: 0,
                gid: 0,
                links: 2,
                contents: Contents::Directory,
                entries: Vec::new(),
            }],
            paths: BTreeMap::from([("/".into(), 0)]),
            label: [0; 16],
        })
    }

    pub fn set_label(&mut self, label: &str) -> io::Result<()> {
        if label.len() > 16 || label.as_bytes().contains(&0) {
            return Err(invalid("ext2 label must be at most 16 bytes without NUL"));
        }
        self.label = [0; 16];
        self.label[..label.len()].copy_from_slice(label.as_bytes());
        Ok(())
    }

    /// Set the guest owner of an existing inode without following symlinks.
    /// A hard link refers to the same inode as its target.
    pub fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> io::Result<()> {
        if uid == u32::MAX || gid == u32::MAX {
            return Err(invalid("invalid Linux owner"));
        }
        let &index = self
            .paths
            .get(path)
            .ok_or_else(|| invalid(format!("missing inode: {path}")))?;
        let node = &mut self.nodes[index];
        node.uid = uid;
        node.gid = gid;
        Ok(())
    }

    /// Apply a directory header encountered after its first child.
    pub fn set_directory_mode(&mut self, path: &str, mode: u16) -> io::Result<()> {
        let &index = self
            .paths
            .get(path)
            .filter(|&&i| matches!(self.nodes[i].contents, Contents::Directory))
            .ok_or_else(|| invalid(format!("not a directory: {path}")))?;
        self.nodes[index].mode = DIR | (mode & 0o7777);
        Ok(())
    }

    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains_key(path)
    }
    pub fn is_directory(&self, path: &str) -> bool {
        self.paths
            .get(path)
            .is_some_and(|&i| matches!(self.nodes[i].contents, Contents::Directory))
    }

    pub fn add_directory(&mut self, path: &str, permissions: u16) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        let links = self.nodes[parent]
            .links
            .checked_add(1)
            .ok_or_else(|| invalid("too many subdirectories"))?;
        self.insert(
            path,
            parent,
            name,
            DIR | (permissions & 0o7777),
            Contents::Directory,
            2,
        )?;
        self.nodes[parent].links = links;
        Ok(())
    }

    pub fn add_file(&mut self, path: &str, permissions: u16, data: Vec<u8>) -> io::Result<()> {
        if data.len() > self.max_file_bytes() {
            return Err(invalid(format!(
                "file exceeds double-indirect limit: {path}"
            )));
        }
        let (parent, name) = self.parent(path)?;
        self.insert(
            path,
            parent,
            name,
            FILE | (permissions & 0o7777),
            Contents::File(data),
            1,
        )
    }

    pub fn max_file_bytes(&self) -> usize {
        file_limit(self.block_size)
    }

    pub fn add_hard_link(&mut self, path: &str, target: &str) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        let &index = self
            .paths
            .get(target)
            .ok_or_else(|| invalid(format!("missing link target: {target}")))?;
        if !matches!(self.nodes[index].contents, Contents::File(_)) {
            return Err(invalid("only regular files may be hard linked"));
        }
        self.nodes[index].links = self.nodes[index]
            .links
            .checked_add(1)
            .ok_or_else(|| invalid("too many hard links"))?;
        self.nodes[parent].entries.push((name, index));
        self.paths.insert(path.into(), index);
        Ok(())
    }

    /// Store the guest's link text verbatim; never resolve it on the build host.
    pub fn add_symlink(&mut self, path: &str, target: &str) -> io::Result<()> {
        if target.is_empty() || target.as_bytes().contains(&0) || target.len() > 4095 {
            return Err(invalid("invalid symlink target"));
        }
        let (parent, name) = self.parent(path)?;
        self.insert(
            path,
            parent,
            name,
            SYMLINK | 0o777,
            Contents::Symlink(target.as_bytes().to_vec()),
            1,
        )
    }

    fn parent(&self, path: &str) -> io::Result<(usize, String)> {
        if !path.starts_with('/') || path == "/" || path.ends_with('/') || self.contains(path) {
            return Err(invalid(format!("invalid or duplicate guest path: {path}")));
        }
        for name in path[1..].split('/') {
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.len() > 255
                || name.as_bytes().contains(&0)
            {
                return Err(invalid(format!("invalid guest filename: {path}")));
            }
        }
        let (parent, name) = path.rsplit_once('/').unwrap();
        let parent = if parent.is_empty() { "/" } else { parent };
        let &index = self
            .paths
            .get(parent)
            .ok_or_else(|| invalid(format!("parent does not exist: {parent}")))?;
        if !matches!(self.nodes[index].contents, Contents::Directory) {
            return Err(invalid("parent is not a directory"));
        }
        Ok((index, name.into()))
    }

    fn insert(
        &mut self,
        path: &str,
        parent: usize,
        name: String,
        mode: u16,
        contents: Contents,
        links: u16,
    ) -> io::Result<()> {
        let inode = u32::try_from(self.nodes.len() + 10).map_err(|_| invalid("too many inodes"))?;
        let index = self.nodes.len();
        self.nodes.push(Node {
            inode,
            parent,
            mode,
            uid: 0,
            gid: 0,
            links,
            contents,
            entries: Vec::new(),
        });
        self.nodes[parent].entries.push((name, index));
        self.paths.insert(path.into(), index);
        Ok(())
    }

    pub fn build(self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(self.size)
            .map_err(|e| invalid(format!("cannot allocate image: {e}")))?;
        let size = self.size;
        self.render(Cursor::new(&mut bytes))?;
        bytes.resize(size, 0);
        Ok(bytes)
    }

    /// Populate a new empty file. Free ext2 blocks remain holes on hosts
    /// supporting sparse files. Discard the file on error.
    pub fn write_file(self, file: &mut std::fs::File) -> io::Result<()> {
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != 0 {
            return Err(invalid("ext2 output must be empty"));
        }
        file.set_len(self.size as u64)?;
        self.render(BufWriter::with_capacity(1024 * 1024, file))
    }

    fn render(self, output: impl Write + Seek) -> io::Result<()> {
        let mut disk = Disk::new(output, self.size, self.block_size)?;
        for node in &self.nodes {
            disk.use_inode(node.inode, matches!(node.contents, Contents::Directory))?;
            match &node.contents {
                Contents::File(data) | Contents::Symlink(data) => disk.write_node(node, data)?,
                Contents::Directory => {
                    disk.write_node(node, &directory_data(node, &self.nodes, self.block_size))?
                }
            }
        }
        disk.finish(self.label)
    }

    pub fn write_to<W: Write>(self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.build()?)
    }
}

fn file_limit(block_size: usize) -> usize {
    let entries = block_size as u64 / 4;
    ((12 + entries + entries * entries) * block_size as u64).min(u32::MAX as u64) as usize
}

fn directory_data(node: &Node, nodes: &[Node], block_size: usize) -> Vec<u8> {
    let mut records = vec![(".", node.inode, 2u8), ("..", nodes[node.parent].inode, 2)];
    records.extend(node.entries.iter().map(|(name, i)| {
        (
            name.as_str(),
            nodes[*i].inode,
            match nodes[*i].mode & 0xf000 {
                DIR => 2,
                SYMLINK => 7,
                _ => 1,
            },
        )
    }));
    let mut result = vec![0; block_size];
    let mut cursor = 0;
    let mut last = 0;
    for (name, inode, kind) in records {
        let len = (8 + name.len() + 3) & !3;
        let in_block = cursor % block_size;
        if in_block + len > block_size {
            put16(
                &mut result,
                last + 4,
                (block_size - last % block_size) as u16,
            );
            cursor = result.len();
            result.resize(result.len() + block_size, 0);
        }
        put32(&mut result, cursor, inode);
        put16(&mut result, cursor + 4, len as u16);
        result[cursor + 6] = name.len() as u8;
        result[cursor + 7] = kind;
        result[cursor + 8..cursor + 8 + name.len()].copy_from_slice(name.as_bytes());
        last = cursor;
        cursor += len;
        // A full block requires a fresh block for the next entry.
        if cursor == result.len() {
            result.resize(result.len() + block_size, 0);
        }
    }
    if cursor % block_size == 0 {
        result.truncate(cursor);
    } else {
        put16(
            &mut result,
            last + 4,
            (block_size - last % block_size) as u16,
        );
    }
    result
}

struct Group {
    // Only the two bitmaps and inode table need random access during allocation.
    tables: Vec<u8>,
    start: usize,
    count: usize,
    block_bitmap: usize,
    inode_bitmap: usize,
    inode_table: usize,
    next: usize,
    used_blocks: usize,
    used_inodes: usize,
    directories: u16,
}

struct Disk<W> {
    output: W,
    next_output_block: usize,
    blocks: usize,
    block_size: usize,
    groups: Vec<Group>,
    gdt_blocks: usize,
    alloc_group: usize,
}

impl<W: Write + Seek> Disk<W> {
    fn new(output: W, size: usize, block_size: usize) -> io::Result<Self> {
        let blocks = size / block_size;
        let first = usize::from(block_size == 1024);
        let blocks_per_group = block_size * 8;
        let inodes_per_group = INODES_PER_GROUP * block_size / BLOCK_SIZE;
        let group_count = (blocks - first).div_ceil(blocks_per_group);
        if group_count > u16::MAX as usize {
            return Err(invalid("too many block groups"));
        }
        let gdt_blocks = (group_count * 32).div_ceil(block_size);
        let mut disk = Self {
            output,
            next_output_block: 0,
            blocks,
            block_size,
            groups: Vec::new(),
            gdt_blocks,
            alloc_group: 0,
        };
        for group in 0..group_count {
            let start = first + group * blocks_per_group;
            let count = (blocks - start).min(blocks_per_group);
            let block_bitmap = start + 1 + gdt_blocks;
            let inode_bitmap = block_bitmap + 1;
            let inode_table = inode_bitmap + 1;
            let next = inode_table + inodes_per_group * INODE_SIZE / block_size;
            if next > start + count {
                return Err(invalid("last block group is too small for metadata"));
            }
            let used_blocks = next - start;
            let mut tables = vec![0; (next - block_bitmap) * block_size];
            for bit in 0..block_size * 8 {
                if bit < used_blocks || bit >= count {
                    set_bit(&mut tables, 0, bit);
                }
            }
            // Inode bitmap padding is allocated too; otherwise fsck reports it.
            for bit in inodes_per_group..block_size * 8 {
                set_bit(&mut tables, block_size, bit);
            }
            let used_inodes = if group == 0 { 10 } else { 0 };
            for bit in 0..used_inodes {
                set_bit(&mut tables, block_size, bit);
            }
            disk.groups.push(Group {
                tables,
                start,
                count,
                block_bitmap,
                inode_bitmap,
                inode_table,
                next,
                used_blocks,
                used_inodes,
                directories: 0,
            });
        }
        Ok(disk)
    }

    fn use_inode(&mut self, inode: u32, directory: bool) -> io::Result<()> {
        let index = inode as usize - 1;
        let inodes_per_group = INODES_PER_GROUP * self.block_size / BLOCK_SIZE;
        let group = self
            .groups
            .get_mut(index / inodes_per_group)
            .ok_or_else(|| invalid("not enough inodes in image"))?;
        if inode != 2 {
            set_bit(&mut group.tables, self.block_size, index % inodes_per_group);
            group.used_inodes += 1;
        }
        if directory {
            group.directories += 1;
        }
        Ok(())
    }

    fn alloc(&mut self) -> io::Result<u32> {
        while let Some(group) = self.groups.get_mut(self.alloc_group) {
            if group.next < group.start + group.count {
                let block = group.next;
                group.next += 1;
                group.used_blocks += 1;
                set_bit(&mut group.tables, 0, block - group.start);
                return Ok(block as u32);
            }
            self.alloc_group += 1;
        }
        Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "image is too small for filesystem contents",
        ))
    }

    // Data and indirect blocks are allocated in order. Seek only when crossing
    // a block group's metadata, keeping even short files in the buffered run.
    fn write_block(&mut self, data: &[u8]) -> io::Result<u32> {
        let block = self.alloc()?;
        if block as usize != self.next_output_block {
            self.output
                .seek(SeekFrom::Start(u64::from(block) * self.block_size as u64))?;
        }
        self.output.write_all(data)?;
        if data.len() < self.block_size {
            self.output
                .write_all(&[0; MAX_BLOCK_SIZE][..self.block_size - data.len()])?;
        }
        self.next_output_block = block as usize + 1;
        Ok(block)
    }

    fn write_node(&mut self, node: &Node, data: &[u8]) -> io::Result<()> {
        if data.len() > file_limit(self.block_size) {
            return Err(invalid("inode exceeds double-indirect block mapping"));
        }
        // ext2 fast symlinks occupy i_block directly, without allocated blocks.
        let inline_link = matches!(node.contents, Contents::Symlink(_)) && data.len() < 60;
        let block_data = if inline_link { &[][..] } else { data };
        let mut blocks = Vec::new();
        for chunk in block_data.chunks(self.block_size) {
            blocks.push(self.write_block(chunk)?);
        }
        let mut pointers = [0; 15];
        let direct = blocks.len().min(12);
        pointers[..direct].copy_from_slice(&blocks[..direct]);
        let mut metadata = 0;
        let entries = self.block_size / 4;
        let single_end = 12 + entries;
        if blocks.len() > 12 {
            pointers[12] = self.pointer_block(&blocks[12..blocks.len().min(single_end)])?;
            metadata += 1;
        }
        if blocks.len() > single_end {
            let mut second = Vec::new();
            for chunk in blocks[single_end..].chunks(entries) {
                second.push(self.pointer_block(chunk)?);
                metadata += 1;
            }
            pointers[13] = self.pointer_block(&second)?;
            metadata += 1;
        }
        let index = node.inode as usize - 1;
        let inodes_per_group = INODES_PER_GROUP * self.block_size / BLOCK_SIZE;
        let tables = &mut self.groups[index / inodes_per_group].tables;
        let offset = 2 * self.block_size + index % inodes_per_group * INODE_SIZE;
        put16(tables, offset, node.mode);
        // Linux stores the upper halves in the OS-specific inode tail.
        put16(tables, offset + 2, node.uid as u16);
        put16(tables, offset + 24, node.gid as u16);
        put16(tables, offset + 120, (node.uid >> 16) as u16);
        put16(tables, offset + 122, (node.gid >> 16) as u16);
        put32(tables, offset + 4, data.len() as u32);
        put16(tables, offset + 26, node.links);
        put32(
            tables,
            offset + 28,
            ((blocks.len() + metadata) * (self.block_size / 512)) as u32,
        );
        if inline_link {
            tables[offset + 40..offset + 40 + data.len()].copy_from_slice(data);
        } else {
            for (i, block) in pointers.into_iter().enumerate() {
                put32(tables, offset + 40 + i * 4, block);
            }
        }
        Ok(())
    }

    fn pointer_block(&mut self, blocks: &[u32]) -> io::Result<u32> {
        let mut data = [0; MAX_BLOCK_SIZE];
        for (i, pointer) in blocks.iter().enumerate() {
            put32(&mut data, i * 4, *pointer);
        }
        self.write_block(&data[..self.block_size])
    }

    fn finish(mut self, label: [u8; 16]) -> io::Result<()> {
        let blocks = self.blocks;
        let inodes_per_group = INODES_PER_GROUP * self.block_size / BLOCK_SIZE;
        let inodes = self.groups.len() * inodes_per_group;
        let free_blocks = self
            .groups
            .iter()
            .map(|g| g.count - g.used_blocks)
            .sum::<usize>();
        let free_inodes = self
            .groups
            .iter()
            .map(|g| inodes_per_group - g.used_inodes)
            .sum::<usize>();
        let mut superblock = vec![0; 1024];
        for (offset, value) in [
            (0, inodes),
            (4, blocks),
            (12, free_blocks),
            (16, free_inodes),
            (20, usize::from(self.block_size == 1024)),
            (24, (self.block_size / 1024).trailing_zeros() as usize),
            (28, (self.block_size / 1024).trailing_zeros() as usize),
            (32, self.block_size * 8),
            (36, self.block_size * 8),
            (40, inodes_per_group),
            (76, 1),
            (84, 11),
            (96, 2),
        ] {
            put32(&mut superblock, offset, value as u32);
        }
        for (offset, value) in [
            (54, 0xffff),
            (56, 0xef53),
            (58, 1),
            (60, 1),
            (88, INODE_SIZE as u16),
        ] {
            put16(&mut superblock, offset, value);
        }
        superblock[104..120].copy_from_slice(b"RustExt2Image001");
        superblock[120..136].copy_from_slice(&label);
        let mut descriptors = vec![0; self.gdt_blocks * self.block_size];
        for (i, g) in self.groups.iter().enumerate() {
            let offset = i * 32;
            put32(&mut descriptors, offset, g.block_bitmap as u32);
            put32(&mut descriptors, offset + 4, g.inode_bitmap as u32);
            put32(&mut descriptors, offset + 8, g.inode_table as u32);
            put16(
                &mut descriptors,
                offset + 12,
                (g.count - g.used_blocks) as u16,
            );
            put16(
                &mut descriptors,
                offset + 14,
                (inodes_per_group - g.used_inodes) as u16,
            );
            put16(&mut descriptors, offset + 16, g.directories);
        }
        // No sparse_super feature: every group contains both backup structures.
        for (i, g) in self.groups.iter().enumerate() {
            put16(&mut superblock, 90, i as u16);
            let offset = g.start * self.block_size;
            let super_offset = if i == 0 { 1024 } else { offset };
            self.output.seek(SeekFrom::Start(super_offset as u64))?;
            self.output.write_all(&superblock)?;
            self.output
                .seek(SeekFrom::Start((offset + self.block_size) as u64))?;
            self.output.write_all(&descriptors)?;
            self.output.write_all(&g.tables)?;
        }
        self.output.flush()
    }
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn set_bit(bytes: &mut [u8], offset: usize, bit: usize) {
    bytes[offset + bit / 8] |= 1 << (bit % 8);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u32_at(bytes: &[u8], off: usize) -> usize {
        u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize
    }
    fn inode(bytes: &[u8], number: usize) -> &[u8] {
        let block_size = BLOCK_SIZE << u32_at(bytes, 1024 + 24);
        let first = usize::from(block_size == BLOCK_SIZE);
        let inodes_per_group = u32_at(bytes, 1024 + 40);
        let group = (number - 1) / inodes_per_group;
        let table = u32_at(bytes, (first + 1) * block_size + group * 32 + 8);
        let off = table * block_size + (number - 1) % inodes_per_group * INODE_SIZE;
        &bytes[off..off + INODE_SIZE]
    }
    fn read_file(bytes: &[u8], number: usize) -> Vec<u8> {
        let block_size = BLOCK_SIZE << u32_at(bytes, 1024 + 24);
        let entries = block_size / 4;
        let node = inode(bytes, number);
        let size = u32_at(node, 4);
        let mut result = Vec::new();
        for index in 0..size.div_ceil(block_size) {
            let block = if index < 12 {
                u32_at(node, 40 + index * 4)
            } else if index < 12 + entries {
                u32_at(bytes, u32_at(node, 88) * block_size + (index - 12) * 4)
            } else {
                let offset = index - 12 - entries;
                let second = u32_at(bytes, u32_at(node, 92) * block_size + offset / entries * 4);
                u32_at(bytes, second * block_size + offset % entries * 4)
            };
            result.extend_from_slice(&bytes[block * block_size..(block + 1) * block_size]);
        }
        result.truncate(size);
        result
    }
    #[test]
    fn files_round_trip_across_direct_indirect_and_groups() {
        let mut builder = ImageBuilder::new(16 * 1024 * 1024).unwrap();
        let data: Vec<_> = (0..9 * 1024 * 1024 + 23).map(|i| (i % 251) as u8).collect();
        builder.add_file("/large", 0o755, data.clone()).unwrap();
        let bytes = builder.build().unwrap();
        assert_eq!(read_file(&bytes, 11), data);
        assert_eq!(u32_at(&bytes, 1024 + 20), 1);
        assert_eq!(u32_at(&bytes, 8193 * 1024 + 4), 16384);
    }
    #[test]
    fn larger_blocks_keep_maps_sector_counts_and_backup_superblocks_consistent() {
        for block_size in [2048, 4096] {
            let mut builder = ImageBuilder::with_block_size(144 * 1024 * 1024, block_size).unwrap();
            let blocks = 12 + block_size / 4 + 1;
            let data = vec![0x5a; blocks * block_size - 17];
            builder.add_file("/data", 0o644, data.clone()).unwrap();
            let image = builder.build().unwrap();
            assert_eq!(read_file(&image, 11), data);
            assert_eq!(u32_at(&image, 1024 + 20), 0);
            assert_eq!(
                u32_at(&image, 1024 + 24),
                (block_size / 1024).trailing_zeros() as usize
            );
            // Single-indirect block, double-indirect root and one leaf.
            assert_eq!(
                u32_at(inode(&image, 11), 28),
                (blocks + 3) * (block_size / 512)
            );
            let backup = u32_at(&image, 1024 + 32) * block_size;
            assert_eq!(&image[backup..backup + 90], &image[1024..1024 + 90]);
            assert_eq!(
                &image[backup + block_size..backup + block_size + 64],
                &image[block_size..block_size + 64]
            );
            let directory = read_file(&image, 2);
            assert_eq!(directory.len(), block_size);
            assert!(directory.windows(4).any(|name| name == b"data"));
        }
    }
    #[test]
    fn four_kib_blocks_accept_libraries_beyond_the_old_file_limit() {
        let mut builder = ImageBuilder::with_block_size(72 * 1024 * 1024, 4096).unwrap();
        let data = vec![0xa5; MAX_FILE_BYTES + 1];
        assert!(builder.max_file_bytes() > data.len());
        builder.add_file("/library", 0o644, data.clone()).unwrap();
        assert_eq!(read_file(&builder.build().unwrap(), 11), data);
        assert!(ImageBuilder::with_block_size(1024 * 1024, 512).is_err());
        assert!(ImageBuilder::with_block_size(1024 * 1024 + 1024, 4096).is_err());
    }
    #[test]
    fn hard_links_share_inodes_and_empty_files_have_no_blocks() {
        let mut builder = ImageBuilder::new(1024 * 1024).unwrap();
        builder.add_directory("/bin", 0o755).unwrap();
        builder.add_file("/bin/app", 0o755, Vec::new()).unwrap();
        builder.add_hard_link("/app", "/bin/app").unwrap();
        let bytes = builder.build().unwrap();
        assert_eq!(&inode(&bytes, 12)[26..28], &2u16.to_le_bytes());
        assert_eq!(u32_at(inode(&bytes, 12), 28), 0);
    }
    #[test]
    fn symlinks_preserve_guest_targets_inline_and_in_blocks() {
        let mut builder = ImageBuilder::new(2 * 1024 * 1024).unwrap();
        builder.add_symlink("/sh", "/bin/busybox").unwrap();
        let long = format!("../{}", "x".repeat(80));
        builder.add_symlink("/long", &long).unwrap();
        // The 60-byte boundary is block-backed, matching ext2-server's reader.
        builder.add_symlink("/boundary", &"x".repeat(60)).unwrap();
        assert!(builder.add_symlink("/empty", "").is_err());
        assert!(builder.add_symlink("/nul", "a\0b").is_err());
        assert!(builder.add_file("/sh/child", 0o644, vec![]).is_err());
        let image = builder.build().unwrap();
        let short = inode(&image, 11);
        assert_eq!(
            u16::from_le_bytes(short[..2].try_into().unwrap()),
            SYMLINK | 0o777
        );
        assert_eq!(u32_at(short, 28), 0);
        assert_eq!(&short[40..52], b"/bin/busybox");
        assert_eq!(read_file(&image, 12), long.as_bytes());
        assert_eq!(read_file(&image, 13), vec![b'x'; 60]);
        let root = read_file(&image, 2);
        let mut offset = 0;
        let mut links = 0;
        while offset < root.len() {
            links += usize::from(root[offset + 7] == 7);
            offset += u16::from_le_bytes(root[offset + 4..offset + 6].try_into().unwrap()) as usize;
        }
        assert_eq!(links, 3);
    }
    #[test]
    fn guest_owners_use_both_halves_and_keep_hard_links_together() {
        let mut image = ImageBuilder::new(1024 * 1024).unwrap();
        image.add_directory("/home", 0o700).unwrap();
        image.add_file("/home/f", 0o600, Vec::new()).unwrap();
        image.add_hard_link("/home/h", "/home/f").unwrap();
        image.add_symlink("/home/l", "f").unwrap();
        assert!(image.set_owner("/home/l", u32::MAX, 0).is_err());
        assert!(image.set_owner("/missing", 0, 0).is_err());
        assert!(image.set_directory_mode("/home/f", 0o700).is_err());
        image.set_owner("/home", 1000, 2000).unwrap();
        image.set_owner("/home/h", 70001, 140002).unwrap();
        image.set_owner("/home/l", 110, 220).unwrap();
        let bytes = image.build().unwrap();
        let owner = |number| {
            let entry = inode(&bytes, number);
            let read = |at| u16::from_le_bytes([entry[at], entry[at + 1]]) as u32;
            (read(2) | read(120) << 16, read(24) | read(122) << 16)
        };
        assert_eq!(owner(2), (0, 0));
        assert_eq!(owner(11), (1000, 2000));
        assert_eq!(owner(12), (70001, 140002));
        assert_eq!(owner(13), (110, 220));
    }

    #[test]
    fn directories_may_span_multiple_blocks() {
        let mut builder = ImageBuilder::new(2 * 1024 * 1024).unwrap();
        for i in 0..200 {
            builder
                .add_file(&format!("/file-{i:03}"), 0o644, vec![])
                .unwrap();
        }
        let bytes = builder.build().unwrap();
        let directory = read_file(&bytes, 2);
        assert!(directory.len() > BLOCK_SIZE);
        let mut cursor = 0;
        let mut entries = 0;
        while cursor < directory.len() {
            let len =
                u16::from_le_bytes(directory[cursor + 4..cursor + 6].try_into().unwrap()) as usize;
            assert!(len >= 8 && cursor % BLOCK_SIZE + len <= BLOCK_SIZE);
            entries += 1;
            cursor += len;
        }
        assert_eq!(entries, 202);
    }
    #[test]
    fn invalid_paths_duplicates_and_capacity_fail() {
        let mut builder = ImageBuilder::new(1024 * 1024).unwrap();
        assert!(builder.add_file("/../escape", 0o644, vec![]).is_err());
        assert!(builder.add_file("/missing/file", 0o644, vec![]).is_err());
        builder
            .add_file("/data", 0o644, vec![0; 1024 * 1024])
            .unwrap();
        assert!(builder.add_directory("/data", 0o755).is_err());
        assert!(builder.build().is_err());
    }
    #[test]
    fn repeatable_and_bitmap_counts_match() {
        fn build() -> Vec<u8> {
            let mut b = ImageBuilder::new(16 * 1024 * 1024).unwrap();
            b.add_directory("/tmp", 0o777).unwrap();
            b.add_file("/tmp/text", 0o644, b"hello".to_vec()).unwrap();
            b.build().unwrap()
        }
        let bytes = build();
        assert_eq!(bytes, build());
        let mut free = 0;
        for group in 0..2 {
            let bitmap = u32_at(&bytes, 2048 + group * 32);
            let count = (bytes.len() / 1024 - (1 + group * 8192)).min(8192);
            for bit in 0..count {
                free += usize::from(bytes[bitmap * 1024 + bit / 8] & (1 << (bit % 8)) == 0);
            }
        }
        assert_eq!(free, u32_at(&bytes, 1024 + 12));
    }
}
