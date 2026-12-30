//! VFS over mounted SYSFS1 (read-only), SYSFS2 (journal-backed writable) and
//! read-only FAT32 filesystems.

#[cfg(feature = "fat32")]
use crate::fat32::root::{Fat32Entry, Fat32Root};
use crate::simple_fs::{Inode, SimpleFs, SimpleFsError};
use crate::simple_fs2::{SimpleFs2Mut, Sysfs2Error};
use crate::sysfs2_disk::SectorDevice;
use crate::sysfs2_journal::persist_mutation;
use alloc::vec::Vec;

const MAX_OPEN_FILES: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VfsError {
    NotMounted,
    NotFound,
    NotAFile,
    NotADirectory,
    IsDirectory,
    BufferTooSmall,
    InvalidPath,
    NameTooLong,
    OutOfHandles,
    Busy,
    IoError,
    BadHandle,
    AlreadyExists,
    DirectoryNotEmpty,
    RootInode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileHandle(pub u32);

#[derive(Clone, Copy)]
struct OpenFile {
    handle: FileHandle,
    inode_index: u32,
    offset: usize,
    /// FAT32 handle state; `None` for SYSFS1/SYSFS2 handles.
    fat32: Option<Fat32OpenState>,
}

/// Per-handle state for an open FAT32 file or directory.
#[derive(Clone, Copy)]
struct Fat32OpenState {
    first_cluster: u32,
    size: u64,
    is_directory: bool,
    /// Number of directory names already consumed by `read_dir`.
    dir_pos: usize,
}

pub struct Vfs<'a> {
    fs: Option<SimpleFs<'a>>,
    sysfs2: Option<Vec<u8>>,
    #[cfg(feature = "fat32")]
    fat32: Option<Fat32Root>,
    root_inode: Option<Inode>,
    handles: [Option<OpenFile>; MAX_OPEN_FILES],
    next_handle: u32,
}

impl<'a> Vfs<'a> {
    pub const fn new() -> Self {
        Self {
            fs: None,
            sysfs2: None,
            #[cfg(feature = "fat32")]
            fat32: None,
            root_inode: None,
            handles: [None; MAX_OPEN_FILES],
            next_handle: 1,
        }
    }

    pub fn mount(&mut self, fs: SimpleFs<'a>) -> Result<(), VfsError> {
        if self.handles.iter().any(Option::is_some) {
            return Err(VfsError::Busy);
        }
        let root = fs
            .inode(fs.superblock.root_inode_index)
            .map_err(map_fs_error)?;
        if !root.is_directory() {
            return Err(VfsError::NotAFile);
        }
        self.fs = Some(fs);
        self.sysfs2 = None;
        #[cfg(feature = "fat32")]
        {
            self.fat32 = None;
        }
        self.root_inode = Some(root);
        Ok(())
    }

    /// Mount an owned, validated SYSFS2 image. Persistent mutations use the
    /// live block-device handle supplied by the root filesystem layer.
    pub fn mount_sysfs2(&mut self, mut image: Vec<u8>) -> Result<(), VfsError> {
        if self.handles.iter().any(Option::is_some) { return Err(VfsError::Busy); }
        let fs = SimpleFs2Mut::parse(&mut image).map_err(map_sysfs2_error)?;
        if !fs.inode(fs.superblock.root_inode).map_err(map_sysfs2_error)?.is_directory() {
            return Err(VfsError::NotAFile);
        }
        self.fs = None;
        self.root_inode = None;
        self.sysfs2 = Some(image);
        #[cfg(feature = "fat32")]
        {
            self.fat32 = None;
        }
        Ok(())
    }

    /// Mount a validated, read-only FAT32 volume. Phase E scope: opening,
    /// reading and directory listing are served; persistent mutations remain
    /// unavailable until the FAT write path ships (Phase F).
    #[cfg(feature = "fat32")]
    pub fn mount_fat32(&mut self, root: Fat32Root) -> Result<(), VfsError> {
        if self.handles.iter().any(Option::is_some) { return Err(VfsError::Busy); }
        self.fs = None;
        self.sysfs2 = None;
        self.root_inode = None;
        self.fat32 = Some(root);
        Ok(())
    }

    #[cfg(feature = "fat32")]
    fn resolve_open_fat32(
        &self,
        path: &str,
    ) -> Result<Option<(u32, Fat32OpenState)>, VfsError> {
        let Some(root) = self.fat32.as_ref() else { return Ok(None); };
        let entry = root.resolve(path)?;
        Ok(Some((
            0u32,
            Fat32OpenState {
                first_cluster: entry.first_cluster,
                size: entry.size,
                is_directory: entry.is_directory,
                dir_pos: 0,
            },
        )))
    }

    fn resolve_open_legacy(&mut self, path: &str) -> Result<(u32, Option<Fat32OpenState>), VfsError> {
        if let Some(fs) = self.fs.as_ref() {
            Ok((fs.resolve_path(path).map_err(map_fs_error)?.0, None))
        } else if let Some(image) = self.sysfs2.as_mut() {
            Ok((resolve_sysfs2_path(image, path)?, None))
        } else {
            Err(VfsError::NotMounted)
        }
    }

    pub fn open(&mut self, path: &str) -> Result<FileHandle, VfsError> {
        #[cfg(feature = "fat32")]
        let resolved = self.resolve_open_fat32(path)?;
        #[cfg(not(feature = "fat32"))]
        let resolved = None;
        let (inode_index, fat32) = match resolved {
            Some(resolved) => resolved,
            None => self.resolve_open_legacy(path)?,
        };
        let slot = self
            .handles
            .iter()
            .position(Option::is_none)
            .ok_or(VfsError::OutOfHandles)?;
        let handle = self.allocate_handle()?;
        self.handles[slot] = Some(OpenFile {
            handle,
            inode_index,
            offset: 0,
            fat32,
        });
        Ok(handle)
    }

    pub fn read(&mut self, handle: FileHandle, buf: &mut [u8]) -> Result<usize, VfsError> {
        let slot = self
            .handles
            .iter()
            .position(|open| open.is_some_and(|open| open.handle == handle))
            .ok_or(VfsError::BadHandle)?;
        let open = self.handles[slot].ok_or(VfsError::BadHandle)?;
        let count = match self.read_fat32(open, buf)? {
            Some(count) => count,
            None => {
                if let Some(fs) = self.fs.as_ref() {
                    let inode = fs.inode(open.inode_index).map_err(map_fs_error)?;
                    if inode.is_directory() { return Err(VfsError::IsDirectory); }
                    fs.read_file_at(&inode, open.offset, buf).map_err(map_fs_error)?
                } else if let Some(image) = self.sysfs2.as_mut() {
                    let fs = SimpleFs2Mut::parse(image).map_err(map_sysfs2_error)?;
                    let inode = fs.inode(open.inode_index).map_err(map_sysfs2_error)?;
                    if inode.is_directory() { return Err(VfsError::IsDirectory); }
                    fs.read_file_at(&inode, open.offset, buf).map_err(map_sysfs2_error)?
                } else { return Err(VfsError::NotMounted); }
            }
        };
        let updated_offset = open.offset.checked_add(count).ok_or(VfsError::IoError)?;
        let open = self.handles[slot].as_mut().ok_or(VfsError::BadHandle)?;
        open.offset = updated_offset;
        Ok(count)
    }

    /// Read whole directory names separated by newline, advancing the directory handle.
    /// If the next complete name cannot fit in an empty output buffer, return BufferTooSmall.
    pub fn read_dir(&mut self, handle: FileHandle, buf: &mut [u8]) -> Result<usize, VfsError> {
        let slot = self
            .handles
            .iter()
            .position(|open| open.is_some_and(|open| open.handle == handle))
            .ok_or(VfsError::BadHandle)?;
        let open = self.handles[slot].ok_or(VfsError::BadHandle)?;
        let (written, entry_offset) = match self.read_dir_fat32(open, buf)? {
            Some(result) => result,
            None => self.read_dir_legacy(open, buf)?,
        };

        let open = self.handles[slot].as_mut().ok_or(VfsError::BadHandle)?;
        open.offset = entry_offset;
        #[cfg(feature = "fat32")]
        if let Some(fat_state) = open.fat32.as_mut() {
            fat_state.dir_pos = entry_offset;
        }
        Ok(written)
    }

    #[cfg(feature = "fat32")]
    fn read_fat32(&self, open: OpenFile, buf: &mut [u8]) -> Result<Option<usize>, VfsError> {
        let Some(fat_state) = open.fat32 else { return Ok(None); };
        let root = self.fat32.as_ref().ok_or(VfsError::NotMounted)?;
        if fat_state.is_directory { return Err(VfsError::IsDirectory); }
        let entry = Fat32Entry {
            first_cluster: fat_state.first_cluster,
            size: fat_state.size,
            is_directory: false,
        };
        Ok(Some(root.read_file_at(&entry, open.offset as u64, buf)?))
    }

    #[cfg(not(feature = "fat32"))]
    fn read_fat32(&self, _open: OpenFile, _buf: &mut [u8]) -> Result<Option<usize>, VfsError> {
        Ok(None)
    }

    #[cfg(feature = "fat32")]
    fn read_dir_fat32(
        &self,
        open: OpenFile,
        buf: &mut [u8],
    ) -> Result<Option<(usize, usize)>, VfsError> {
        let Some(fat_state) = open.fat32 else { return Ok(None); };
        let root = self.fat32.as_ref().ok_or(VfsError::NotMounted)?;
        if !fat_state.is_directory { return Err(VfsError::NotADirectory); }
        let dir = Fat32Entry {
            first_cluster: fat_state.first_cluster,
            size: 0,
            is_directory: true,
        };
        let names = root.list_dir_names(&dir)?;
        let mut written = 0usize;
        let mut pos = fat_state.dir_pos;
        for name in names.iter().skip(pos) {
            let needed = name.len().checked_add(1).ok_or(VfsError::IoError)?;
            if needed > buf.len().saturating_sub(written) {
                if written == 0 { return Err(VfsError::BufferTooSmall); }
                break;
            }
            buf[written..written + name.len()].copy_from_slice(name.as_bytes());
            buf[written + name.len()] = b'\n';
            written += needed;
            pos += 1;
        }
        Ok(Some((written, pos)))
    }

    #[cfg(not(feature = "fat32"))]
    fn read_dir_fat32(
        &self,
        _open: OpenFile,
        _buf: &mut [u8],
    ) -> Result<Option<(usize, usize)>, VfsError> {
        Ok(None)
    }

    fn read_dir_legacy(&mut self, open: OpenFile, buf: &mut [u8]) -> Result<(usize, usize), VfsError> {
        if let Some(fs) = self.fs.as_ref() {
            let directory = fs.inode(open.inode_index).map_err(map_fs_error)?;
            if !directory.is_directory() { return Err(VfsError::NotADirectory); }
            let mut written = 0usize;
            let mut entry_offset = 0usize;
            for entry in fs.list_dir(&directory).map_err(map_fs_error)? {
                let (_index, inode) = entry.map_err(map_fs_error)?;
                if entry_offset < open.offset { entry_offset += 1; continue; }
                let name = inode.name_str().ok_or(VfsError::IoError)?;
                let needed = name.len().checked_add(1).ok_or(VfsError::IoError)?;
                if needed > buf.len().saturating_sub(written) {
                    if written == 0 { return Err(VfsError::BufferTooSmall); }
                    break;
                }
                buf[written..written + name.len()].copy_from_slice(name.as_bytes());
                buf[written + name.len()] = b'\n';
                written += needed;
                entry_offset += 1;
            }
            (written, entry_offset)
        } else if let Some(image) = self.sysfs2.as_mut() {
            let fs = SimpleFs2Mut::parse(image).map_err(map_sysfs2_error)?;
            fs.read_dir_at(open.inode_index, open.offset, buf).map_err(map_sysfs2_error)?
        } else { return Err(VfsError::NotMounted); };

        let open = self.handles[slot].as_mut().ok_or(VfsError::BadHandle)?;
        open.offset = entry_offset;
        if let Some(fat_state) = open.fat32.as_mut() {
            fat_state.dir_pos = entry_offset;
        }
        Ok(written)
    }

    /// Create an empty SYSFS2 file and persist its namespace/allocation changes.
    /// SYSFS1 remains intentionally read-only.
    pub fn create_file_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        path: &str,
        device: &mut D,
        start_lba: u64,
    ) -> Result<(), VfsError> {
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        if path.is_empty() || !path.starts_with('/') || path == "/" {
            return Err(VfsError::InvalidPath);
        }
        let (parent_path, name) = path.rsplit_once('/').ok_or(VfsError::InvalidPath)?;
        if name.is_empty() || name == "." || name == ".." || name.len() > 46
            || name.as_bytes().iter().any(|byte| *byte == 0 || *byte == b'/') {
            return Err(if name.len() > 46 { VfsError::NameTooLong } else { VfsError::InvalidPath });
        }
        let parent_path = if parent_path.is_empty() { "/" } else { parent_path };
        let mut candidate = mounted.clone();
        let parent = resolve_sysfs2_path(&mut candidate, parent_path)?;
        {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.create_file(parent, name).map_err(map_sysfs2_error)?;
        }
        persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
        Ok(())
    }

    /// Create an empty SYSFS2 directory and commit its namespace/allocation changes.
    pub fn create_dir_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        path: &str,
        device: &mut D,
        start_lba: u64,
    ) -> Result<(), VfsError> {
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        let (parent_path, name) = split_mutation_path(path)?;
        let mut candidate = mounted.clone();
        let parent = resolve_sysfs2_path(&mut candidate, parent_path)?;
        {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.create_dir(parent, name).map_err(map_sysfs2_error)?;
        }
        persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
        Ok(())
    }

    /// Remove a regular SYSFS2 file and reclaim its inode/extent atomically.
    pub fn remove_file_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        path: &str,
        device: &mut D,
        start_lba: u64,
    ) -> Result<(), VfsError> {
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        let (parent_path, name) = split_mutation_path(path)?;
        let mut candidate = mounted.clone();
        let parent = resolve_sysfs2_path(&mut candidate, parent_path)?;
        let child = {
            let fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.lookup_child(parent, name).map_err(map_sysfs2_error)?
        };
        if self.handles.iter().flatten().any(|open| open.inode_index == child) {
            return Err(VfsError::Busy);
        }
        {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.remove_file(parent, name).map_err(map_sysfs2_error)?;
        }
        persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
        Ok(())
    }

    /// Remove an empty SYSFS2 directory; recursive deletion is intentionally unsupported.
    pub fn remove_empty_dir_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        path: &str,
        device: &mut D,
        start_lba: u64,
    ) -> Result<(), VfsError> {
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        let (parent_path, name) = split_mutation_path(path)?;
        let mut candidate = mounted.clone();
        let parent = resolve_sysfs2_path(&mut candidate, parent_path)?;
        let child = {
            let fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.lookup_child(parent, name).map_err(map_sysfs2_error)?
        };
        if self.handles.iter().flatten().any(|open| open.inode_index == child) {
            return Err(VfsError::Busy);
        }
        {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.remove_empty_dir(parent, name).map_err(map_sysfs2_error)?;
        }
        persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
        Ok(())
    }

    /// Change a regular file's logical size and durably commit its inode metadata.
    pub fn truncate_file_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        path: &str,
        size: u32,
        device: &mut D,
        start_lba: u64,
    ) -> Result<(), VfsError> {
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        let mut candidate = mounted.clone();
        let inode = resolve_sysfs2_path(&mut candidate, path)?;
        {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            let current = fs.inode(inode).map_err(map_sysfs2_error)?;
            if size > current.size {
                // Reuse the transactional extent-growth path; the gap and final byte
                // are zero-filled, so extending truncate never exposes stale data.
                fs.write_file_at_growing(inode, size as usize - 1, &[0])
                    .map_err(map_sysfs2_error)?;
            } else {
                fs.truncate_file(inode, size).map_err(map_sysfs2_error)?;
            }
        }
        persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
        Ok(())
    }

    /// Write at the current file offset and advance it only after durable commit.
    pub fn write_persistent<D: SectorDevice + ?Sized>(
        &mut self,
        handle: FileHandle,
        bytes: &[u8],
        device: &mut D,
        start_lba: u64,
    ) -> Result<usize, VfsError> {
        let slot = self.handles.iter()
            .position(|open| open.is_some_and(|open| open.handle == handle))
            .ok_or(VfsError::BadHandle)?;
        let open = self.handles[slot].ok_or(VfsError::BadHandle)?;
        let mounted = self.sysfs2.as_mut().ok_or(VfsError::NotMounted)?;
        let mut candidate = mounted.clone();
        let count = {
            let mut fs = SimpleFs2Mut::parse(&mut candidate).map_err(map_sysfs2_error)?;
            fs.write_file_at_growing(open.inode_index, open.offset, bytes).map_err(map_sysfs2_error)?
        };
        if count != 0 {
            persist_mutation(device, start_lba, mounted, &candidate).map_err(|_| VfsError::IoError)?;
            let updated = open.offset.checked_add(count).ok_or(VfsError::IoError)?;
            self.handles[slot].as_mut().ok_or(VfsError::BadHandle)?.offset = updated;
        }
        Ok(count)
    }

    pub fn close(&mut self, handle: FileHandle) -> Result<(), VfsError> {
        let slot = self
            .handles
            .iter()
            .position(|open| open.is_some_and(|open| open.handle == handle))
            .ok_or(VfsError::BadHandle)?;
        self.handles[slot] = None;
        Ok(())
    }

    fn allocate_handle(&mut self) -> Result<FileHandle, VfsError> {
        for _ in 0..=MAX_OPEN_FILES {
            let candidate = self.next_handle;
            self.next_handle = self.next_handle.wrapping_add(1).max(1);
            if candidate != 0
                && !self
                    .handles
                    .iter()
                    .flatten()
                    .any(|open| open.handle.0 == candidate)
            {
                return Ok(FileHandle(candidate));
            }
        }
        Err(VfsError::OutOfHandles)
    }
}

impl Default for Vfs<'_> {
    fn default() -> Self {
        Self::new()
    }
}

fn split_mutation_path(path: &str) -> Result<(&str, &str), VfsError> {
    if path.is_empty() || !path.starts_with('/') || path == "/" {
        return Err(VfsError::InvalidPath);
    }
    let (parent, name) = path.rsplit_once('/').ok_or(VfsError::InvalidPath)?;
    if name.is_empty() || name == "." || name == ".." {
        return Err(VfsError::InvalidPath);
    }
    if name.len() > 46 { return Err(VfsError::NameTooLong); }
    let parent = if parent.is_empty() { "/" } else { parent };
    Ok((parent, name))
}

fn resolve_sysfs2_path(image: &mut [u8], path: &str) -> Result<u32, VfsError> {
    if path.is_empty() || !path.starts_with('/') { return Err(VfsError::InvalidPath); }
    let fs = SimpleFs2Mut::parse(image).map_err(map_sysfs2_error)?;
    let mut current = fs.superblock.root_inode;
    if path == "/" { return Ok(current); }
    for component in path[1..].split('/') {
        if component.is_empty() || component == "." || component == ".." { return Err(VfsError::InvalidPath); }
        if component.len() > 46 { return Err(VfsError::NameTooLong); }
        current = fs.lookup_child(current, component).map_err(map_sysfs2_error)?;
    }
    Ok(current)
}

fn map_sysfs2_error(error: Sysfs2Error) -> VfsError {
    match error {
        Sysfs2Error::NotFound => VfsError::NotFound,
        Sysfs2Error::NotADirectory => VfsError::NotADirectory,
        Sysfs2Error::IsDirectory => VfsError::IsDirectory,
        Sysfs2Error::BufferTooSmall => VfsError::BufferTooSmall,
        Sysfs2Error::AlreadyExists => VfsError::AlreadyExists,
        Sysfs2Error::DirectoryNotEmpty => VfsError::DirectoryNotEmpty,
        Sysfs2Error::RootInode => VfsError::RootInode,
        Sysfs2Error::InvalidName => VfsError::NameTooLong,
        _ => VfsError::IoError,
    }
}

fn map_fs_error(error: SimpleFsError) -> VfsError {
    match error {
        SimpleFsError::InodeNotFound => VfsError::NotFound,
        SimpleFsError::NotADirectory => VfsError::NotADirectory,
        SimpleFsError::InvalidPath => VfsError::InvalidPath,
        SimpleFsError::NameTooLong => VfsError::NameTooLong,
        SimpleFsError::BadMagic
        | SimpleFsError::BadVersion
        | SimpleFsError::TruncatedImage
        | SimpleFsError::BlockOutOfRange
        | SimpleFsError::InvalidInode => VfsError::IoError,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use std::vec;
    use std::vec::Vec;

    fn make_sysfs2_image() -> Vec<u8> {
        const BS: usize = 512;
        let (inode_count, data_blocks) = (8u32, 16u32);
        let (inode_bitmap, data_bitmap, journal, inode_table, data_start) = (1u32, 2u32, 3u32, 13u32, 14u32);
        let total = data_start + data_blocks;
        let mut image = vec![0u8; total as usize * BS];
        image[0..6].copy_from_slice(b"SYSFS2");
        image[6..10].copy_from_slice(&2u32.to_le_bytes());
        image[10..14].copy_from_slice(&(BS as u32).to_le_bytes());
        image[14..18].copy_from_slice(&total.to_le_bytes());
        image[18..22].copy_from_slice(&inode_count.to_le_bytes());
        image[22..26].copy_from_slice(&0u32.to_le_bytes());
        image[26..30].copy_from_slice(&inode_bitmap.to_le_bytes());
        image[30..34].copy_from_slice(&1u32.to_le_bytes());
        image[34..38].copy_from_slice(&data_bitmap.to_le_bytes());
        image[38..42].copy_from_slice(&1u32.to_le_bytes());
        image[42..46].copy_from_slice(&journal.to_le_bytes());
        image[46..50].copy_from_slice(&10u32.to_le_bytes());
        image[50..54].copy_from_slice(&inode_table.to_le_bytes());
        image[54..58].copy_from_slice(&1u32.to_le_bytes());
        image[58..62].copy_from_slice(&data_start.to_le_bytes());
        image[62..66].copy_from_slice(&data_blocks.to_le_bytes());
        image[BS] = 0b11;
        for bit in inode_count..4096 { image[BS + bit as usize / 8] |= 1 << (bit % 8); }
        image[2 * BS] = 0b11;
        for bit in data_blocks..4096 { image[2 * BS + bit as usize / 8] |= 1 << (bit % 8); }
        let root = inode_table as usize * BS;
        image[root..root + 2].copy_from_slice(&1u16.to_le_bytes());
        image[root + 2..root + 6].copy_from_slice(&4u32.to_le_bytes());
        image[root + 6..root + 10].copy_from_slice(&1u32.to_le_bytes());
        image[root + 10..root + 14].copy_from_slice(&1u32.to_le_bytes());
        image[root + 14..root + 18].copy_from_slice(b"root");
        let file = root + 64;
        image[file + 2..file + 6].copy_from_slice(&5u32.to_le_bytes());
        image[file + 6..file + 10].copy_from_slice(&0u32.to_le_bytes());
        image[file + 10..file + 14].copy_from_slice(&1u32.to_le_bytes());
        image[file + 14..file + 23].copy_from_slice(b"hello.txt");
        let directory = (data_start as usize + 1) * BS;
        image[directory..directory + 4].copy_from_slice(&1u32.to_le_bytes());
        image[data_start as usize * BS..data_start as usize * BS + 5].copy_from_slice(b"hello");
        let mut crc = 0xFFFF_FFFFu32;
        for (index, byte) in image[..BS].iter().enumerate() {
            let value = if (74..78).contains(&index) { 0 } else { *byte };
            crc ^= value as u32;
            for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
        }
        image[74..78].copy_from_slice(&(!crc).to_le_bytes());
        image
    }

    fn make_test_image() -> Vec<u8> {
        let mut data = vec![0; 1536];
        data[0..6].copy_from_slice(b"SYSFS1");
        data[6..10].copy_from_slice(&1u32.to_le_bytes());
        data[10..14].copy_from_slice(&512u32.to_le_bytes());
        data[14..18].copy_from_slice(&2u32.to_le_bytes());
        data[18..22].copy_from_slice(&1u32.to_le_bytes());
        data[22..26].copy_from_slice(&0u32.to_le_bytes());
        data[512..514].copy_from_slice(&1u16.to_le_bytes());
        data[578..582].copy_from_slice(&5u32.to_le_bytes());
        data[582..586].copy_from_slice(&0u32.to_le_bytes());
        data[586..590].copy_from_slice(&1u32.to_le_bytes());
        data[590..599].copy_from_slice(b"hello.txt");
        data[1024..1029].copy_from_slice(b"hello");
        data
    }

    fn mounted_vfs(image: &[u8]) -> Vfs<'_> {
        let fs = SimpleFs::parse(image).expect("valid SYSFS image");
        let mut vfs = Vfs::new();
        vfs.mount(fs).expect("mount SYSFS image");
        vfs
    }

    struct MemoryDisk {
        sectors: Vec<[u8; 512]>,
    }

    impl crate::sysfs2_disk::SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 { self.sectors.len() as u64 }
        fn read_sector(&mut self, lba: u64, sector: &mut [u8; 512]) -> Result<(), crate::sysfs2_disk::BlockDeviceError> {
            let source = self.sectors.get(lba as usize).ok_or(crate::sysfs2_disk::BlockDeviceError::OutOfRange)?;
            sector.copy_from_slice(source);
            Ok(())
        }
        fn write_sector(&mut self, lba: u64, sector: &[u8; 512]) -> Result<(), crate::sysfs2_disk::BlockDeviceError> {
            let target = self.sectors.get_mut(lba as usize).ok_or(crate::sysfs2_disk::BlockDeviceError::OutOfRange)?;
            target.copy_from_slice(sector);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), crate::sysfs2_disk::BlockDeviceError> { Ok(()) }
    }

    impl MemoryDisk {
        fn from_image(image: &[u8]) -> Self {
            let sectors = image.chunks_exact(512).map(|chunk| {
                let mut sector = [0u8; 512];
                sector.copy_from_slice(chunk);
                sector
            }).collect();
            Self { sectors }
        }
        fn image(&self) -> Vec<u8> {
            self.sectors.iter().flat_map(|sector| sector.iter().copied()).collect()
        }
    }

    #[test]
    fn sysfs2_create_and_write_are_committed_and_survive_remount() {
        let image = make_sysfs2_image();
        let mut disk = MemoryDisk::from_image(&image);
        let mut vfs = Vfs::new();
        vfs.mount_sysfs2(image).expect("mount valid SYSFS2 image");

        vfs.create_file_persistent("/created.bin", &mut disk, 0)
            .expect("persist new file");
        let handle = vfs.open("/created.bin").expect("open created file");
        assert_eq!(vfs.write_persistent(handle, b"durable payload", &mut disk, 0), Ok(15));
        vfs.close(handle).unwrap();

        let mut persisted = crate::sysfs2_disk::load_sysfs2(&mut disk, 0)
            .expect("reload committed SYSFS2 image");
        let mut fs = SimpleFs2Mut::parse(&mut persisted).expect("validate persisted image");
        let root_inode = fs.superblock.root_inode;
        let inode = fs.lookup_child(root_inode, "created.bin").unwrap();
        let record = fs.inode(inode).unwrap();
        let mut contents = [0u8; 32];
        let count = fs.read_file_at(&record, 0, &mut contents).unwrap();
        assert_eq!(&contents[..count], b"durable payload");
        assert_eq!(fs.superblock.generation, 2);
    }

    #[test]
    fn sysfs2_mount_open_read_and_readdir_use_the_existing_vfs_contract() {
        let image = make_sysfs2_image();
        let mut vfs = Vfs::new();
        vfs.mount_sysfs2(image).expect("mount valid SYSFS2 image");
        let file = vfs.open("/hello.txt").expect("open SYSFS2 file");
        let mut content = [0u8; 8];
        assert_eq!(vfs.read(file, &mut content), Ok(5));
        assert_eq!(&content[..5], b"hello");
        assert_eq!(vfs.read(file, &mut content), Ok(0));
        vfs.close(file).unwrap();
        let root = vfs.open("/").expect("open SYSFS2 root");
        let mut names = [0u8; 32];
        let count = vfs.read_dir(root, &mut names).expect("read SYSFS2 root");
        assert_eq!(&names[..count], b"hello.txt\n");
    }

    #[test]
    fn mount_open_read_and_close_track_file_offsets() {
        let image = make_test_image();
        let mut vfs = mounted_vfs(&image);
        let handle = vfs.open("/hello.txt").expect("open file");
        let mut first = [0; 2];
        let mut rest = [0; 8];
        assert_eq!(vfs.read(handle, &mut first), Ok(2));
        assert_eq!(&first, b"he");
        assert_eq!(vfs.read(handle, &mut rest), Ok(3));
        assert_eq!(&rest[..3], b"llo");
        assert_eq!(vfs.read(handle, &mut rest), Ok(0));
        assert_eq!(vfs.close(handle), Ok(()));
        assert_eq!(vfs.read(handle, &mut rest), Err(VfsError::BadHandle));
        assert_eq!(vfs.close(handle), Err(VfsError::BadHandle));
    }

    fn make_tree_image() -> Vec<u8> {
        let mut data = vec![0; 512 * 7];
        data[0..6].copy_from_slice(b"SYSFS1");
        data[6..10].copy_from_slice(&1u32.to_le_bytes());
        data[10..14].copy_from_slice(&512u32.to_le_bytes());
        data[14..18].copy_from_slice(&6u32.to_le_bytes());
        data[18..22].copy_from_slice(&5u32.to_le_bytes());
        data[22..26].copy_from_slice(&0u32.to_le_bytes());
        fn inode(data: &mut [u8], index: usize, mode: u16, size: u32, first: u32, blocks: u32, name: &[u8]) {
            let offset = 512 + index * 64;
            data[offset..offset + 2].copy_from_slice(&mode.to_le_bytes());
            data[offset + 2..offset + 6].copy_from_slice(&size.to_le_bytes());
            data[offset + 6..offset + 10].copy_from_slice(&first.to_le_bytes());
            data[offset + 10..offset + 14].copy_from_slice(&blocks.to_le_bytes());
            data[offset + 14..offset + 14 + name.len()].copy_from_slice(name);
        }
        inode(&mut data, 0, 1, 12, 0, 1, b"root");
        inode(&mut data, 1, 0, 6, 2, 1, b"hello.txt");
        inode(&mut data, 2, 1, 8, 1, 1, b"docs");
        inode(&mut data, 3, 0, 7, 3, 1, b"readme.txt");
        inode(&mut data, 4, 0, 6, 4, 1, b"notes.txt");
        inode(&mut data, 5, 1, 0, 0, 0, b"empty");
        data[1024..1036].copy_from_slice(&[1u32, 2, 5].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>());
        data[1536..1544].copy_from_slice(&[3u32, 4].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>());
        data[2048..2054].copy_from_slice(b"hello\n");
        data[2560..2567].copy_from_slice(b"Readme\n");
        data[3072..3078].copy_from_slice(b"Notes\n");
        data
    }

    #[test]
    fn opens_directories_and_reads_names_as_newline_separated_entries() {
        let image = make_tree_image();
        let filesystem = SimpleFs::parse(&image).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount(filesystem).unwrap();

        let root = vfs.open("/").unwrap();
        let mut output = [0u8; 128];
        let count = vfs.read_dir(root, &mut output).unwrap();
        assert_eq!(&output[..count], b"hello.txt\ndocs\nempty\n");

        let docs = vfs.open("/docs").unwrap();
        let count = vfs.read_dir(docs, &mut output).unwrap();
        assert_eq!(&output[..count], b"readme.txt\nnotes.txt\n");

        let empty = vfs.open("/empty").unwrap();
        assert_eq!(vfs.read_dir(empty, &mut output), Ok(0));
    }

    #[test]
    fn directory_and_file_operations_report_not_directory_and_is_directory() {
        let image = make_tree_image();
        let filesystem = SimpleFs::parse(&image).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount(filesystem).unwrap();

        let file = vfs.open("/hello.txt").unwrap();
        let mut output = [0u8; 128];
        assert_eq!(vfs.read_dir(file, &mut output), Err(VfsError::NotADirectory));

        let directory = vfs.open("/docs").unwrap();
        assert_eq!(vfs.read(directory, &mut output), Err(VfsError::IsDirectory));
        assert_eq!(vfs.read_dir(directory, &mut [0u8; 2]), Err(VfsError::BufferTooSmall));
        let count = vfs.read_dir(directory, &mut output).unwrap();
        assert_eq!(&output[..count], b"readme.txt\nnotes.txt\n");
    }

    #[test]
    fn directory_reads_resume_at_the_next_entry_and_finish_at_eof() {
        let image = make_tree_image();
        let filesystem = SimpleFs::parse(&image).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount(filesystem).unwrap();

        let docs = vfs.open("/docs").unwrap();
        let mut small = [0u8; 12];
        let first = vfs.read_dir(docs, &mut small).unwrap();
        assert_eq!(&small[..first], b"readme.txt\n");
        let second = vfs.read_dir(docs, &mut small).unwrap();
        assert_eq!(&small[..second], b"notes.txt\n");
        assert_eq!(vfs.read_dir(docs, &mut small), Ok(0));
        assert_eq!(vfs.close(docs), Ok(()));
    }

    #[test]
    fn resolves_nested_files_and_rejects_missing_directory_components() {
        let image = make_tree_image();
        let filesystem = SimpleFs::parse(&image).unwrap();
        let mut vfs = Vfs::new();
        vfs.mount(filesystem).unwrap();
        assert_eq!(vfs.open("/absent"), Err(VfsError::NotFound));

        let handle = vfs.open("/docs/readme.txt").unwrap();
        let mut output = [0u8; 16];
        let count = vfs.read(handle, &mut output).unwrap();
        assert_eq!(&output[..count], b"Readme\n");
        assert_eq!(vfs.open("/absent/file.txt"), Err(VfsError::NotFound));
    }

    #[test]
    fn rejects_invalid_paths_and_unmounted_access() {
        let image = make_test_image();
        let mut vfs = Vfs::new();
        assert_eq!(vfs.open("/hello.txt"), Err(VfsError::NotMounted));
        vfs.mount(SimpleFs::parse(&image).unwrap()).unwrap();
        assert_eq!(vfs.open("missing.txt"), Err(VfsError::InvalidPath));
        assert_eq!(vfs.open("/missing.txt"), Err(VfsError::NotFound));
        assert_eq!(vfs.open("../hello.txt"), Err(VfsError::InvalidPath));
        assert_eq!(vfs.open(&format!("/{}", "x".repeat(47))), Err(VfsError::NameTooLong));
        assert_eq!(vfs.open(""), Err(VfsError::InvalidPath));
    }

    #[test]
    fn handles_are_independent_and_limited() {
        let image = make_test_image();
        let mut vfs = mounted_vfs(&image);
        let first = vfs.open("/hello.txt").unwrap();
        let second = vfs.open("/hello.txt").unwrap();
        assert_ne!(first, second);

        for _ in 2..MAX_OPEN_FILES {
            vfs.open("/hello.txt").unwrap();
        }
        assert_eq!(vfs.open("/hello.txt"), Err(VfsError::OutOfHandles));

        vfs.close(first).unwrap();
        let replacement = vfs.open("/hello.txt").unwrap();
        assert_ne!(replacement, first);
        let mut content = [0; 8];
        assert_eq!(vfs.read(second, &mut content), Ok(5));
        assert_eq!(&content[..5], b"hello");
    }

    #[test]
    fn persistent_file_lifecycle_reclaims_only_after_close_and_survives_remount() {
        let image = make_sysfs2_image();
        let mut disk = MemoryDisk::from_image(&image);
        let mut vfs = Vfs::new();
        vfs.mount_sysfs2(image).expect("mount SYSFS2");

        vfs.create_dir_persistent("/work", &mut disk, 0).expect("create directory");
        vfs.create_file_persistent("/work/tmp.txt", &mut disk, 0).expect("create file");
        let handle = vfs.open("/work/tmp.txt").expect("open file");
        assert_eq!(vfs.write_persistent(handle, b"abcdefgh", &mut disk, 0), Ok(8));
        let verify_handle = vfs.open("/work/tmp.txt").expect("open pre-truncate file");
        let mut before_truncate = [0u8; 8];
        assert_eq!(vfs.read(verify_handle, &mut before_truncate), Ok(8));
        assert_eq!(&before_truncate, b"abcdefgh");
        vfs.close(verify_handle).expect("close pre-truncate file");

        let (inode_index, original_extent) = {
            let fs = SimpleFs2Mut::parse(vfs.sysfs2.as_mut().expect("mounted SYSFS2 image"))
                .expect("parse pre-truncate image");
            let directory = fs
                .lookup_child(fs.superblock.root_inode, "work")
                .expect("lookup work directory");
            let inode_index = fs.lookup_child(directory, "tmp.txt").expect("lookup file");
            let inode = fs.inode(inode_index).expect("read pre-truncate inode");
            assert_eq!(inode.size, 8);
            (inode_index, (inode.first_block, inode.block_count))
        };
        assert_eq!(
            vfs.remove_file_persistent("/work/tmp.txt", &mut disk, 0),
            Err(VfsError::Busy)
        );

        vfs.truncate_file_persistent("/work/tmp.txt", 3, &mut disk, 0)
            .expect("truncate file");
        {
            let fs = SimpleFs2Mut::parse(vfs.sysfs2.as_mut().expect("mounted SYSFS2 image"))
                .expect("parse truncated image");
            let inode = fs.inode(inode_index).expect("read truncated inode");
            assert_eq!(inode.size, 3);
            assert_eq!((inode.first_block, inode.block_count), original_extent);
            let mut after_truncate = [0u8; 8];
            assert_eq!(fs.read_file_at(&inode, 0, &mut after_truncate), Ok(3));
            assert_eq!(&after_truncate[..3], b"abc");
        }
        vfs.close(handle).expect("close original file handle");
        let handle = vfs.open("/work/tmp.txt").expect("reopen truncated file");
        let mut contents = [0u8; 8];
        assert_eq!(vfs.read(handle, &mut contents), Ok(3));
        assert_eq!(&contents[..3], b"abc");
        vfs.close(handle).expect("close truncated file handle");

        vfs.truncate_file_persistent("/work/tmp.txt", 700, &mut disk, 0)
            .expect("extend file with zero-filled growth");
        let handle = vfs.open("/work/tmp.txt").expect("open extended file");
        let mut extended = alloc::vec![0xFF; 700];
        assert_eq!(vfs.read(handle, &mut extended), Ok(700));
        assert_eq!(&extended[..3], b"abc");
        assert!(extended[3..].iter().all(|byte| *byte == 0));
        vfs.close(handle).expect("close extended file");

        vfs.remove_file_persistent("/work/tmp.txt", &mut disk, 0)
            .expect("unlink file");
        vfs.remove_empty_dir_persistent("/work", &mut disk, 0)
            .expect("remove empty directory");

        let mut persisted = crate::sysfs2_disk::load_sysfs2(&mut disk, 0)
            .expect("reload committed volume");
        let fs = SimpleFs2Mut::parse(&mut persisted).expect("validate remounted volume");
        assert_eq!(fs.lookup_child(fs.superblock.root_inode, "work"), Err(Sysfs2Error::NotFound));
        assert_eq!(fs.superblock.generation, 7);
    }
}