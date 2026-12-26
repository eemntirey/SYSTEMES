//! SYSFS2 versioned image validation and mutable allocation primitives.
//!
//! SYSFS1 remains handled by `simple_fs` and is never writable through this API.

const BLOCK_SIZE: usize = 512;
const INODE_SIZE: usize = 64;
const NAME_SIZE: usize = 46;
const DIRECTORY_FLAG: u16 = 1;
const JOURNAL_BLOCKS: u32 = 10;
const SUPERBLOCK_CHECKSUM_OFFSET: usize = 74;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sysfs2Error {
    BadMagic,
    BadVersion,
    BadChecksum,
    InvalidLayout,
    TruncatedImage,
    InvalidInode,
    InvalidExtent,
    NoFreeInode,
    NoContiguousExtent,
    InvalidName,
    NotADirectory,
    IsDirectory,
    NotFound,
    AlreadyExists,
    DirectoryFull,
    BufferTooSmall,
    FileTooLarge,
    RootInode,
    DirectoryNotEmpty,
    InodeReferenced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sysfs2Superblock {
    pub total_blocks: u32,
    pub inode_count: u32,
    pub root_inode: u32,
    pub inode_bitmap_start: u32,
    pub inode_bitmap_blocks: u32,
    pub data_bitmap_start: u32,
    pub data_bitmap_blocks: u32,
    pub journal_start: u32,
    pub journal_blocks: u32,
    pub inode_table_start: u32,
    pub inode_table_blocks: u32,
    pub data_start: u32,
    pub data_blocks: u32,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sysfs2Inode {
    pub index: u32,
    pub mode: u16,
    pub size: u32,
    pub first_block: u32,
    pub block_count: u32,
    pub name: [u8; NAME_SIZE],
}

impl Sysfs2Inode {
    pub fn is_directory(&self) -> bool { self.mode & DIRECTORY_FLAG != 0 }

    pub fn name_str(&self) -> Option<&str> {
        let len = self.name.iter().position(|b| *b == 0).unwrap_or(NAME_SIZE);
        core::str::from_utf8(&self.name[..len]).ok()
    }
}

/// A validated in-memory SYSFS2 image. Mutations affect only this image; disk
/// persistence and crash recovery are deliberately provided by the block layer.
pub struct SimpleFs2Mut<'a> {
    image: &'a mut [u8],
    pub superblock: Sysfs2Superblock,
}

impl<'a> SimpleFs2Mut<'a> {
    pub fn parse(image: &'a mut [u8]) -> Result<Self, Sysfs2Error> {
        if image.len() < BLOCK_SIZE { return Err(Sysfs2Error::TruncatedImage); }
        if image.get(0..6) != Some(b"SYSFS2".as_slice()) { return Err(Sysfs2Error::BadMagic); }
        if get_u32(image, 6) != Some(2) || get_u32(image, 10) != Some(BLOCK_SIZE as u32) {
            return Err(Sysfs2Error::BadVersion);
        }
        if crc32_sector(&image[..BLOCK_SIZE], Some(SUPERBLOCK_CHECKSUM_OFFSET))
            != get_u32(image, SUPERBLOCK_CHECKSUM_OFFSET).ok_or(Sysfs2Error::TruncatedImage)? {
            return Err(Sysfs2Error::BadChecksum);
        }
        let sb = Sysfs2Superblock {
            total_blocks: get_u32(image, 14).ok_or(Sysfs2Error::TruncatedImage)?,
            inode_count: get_u32(image, 18).ok_or(Sysfs2Error::TruncatedImage)?,
            root_inode: get_u32(image, 22).ok_or(Sysfs2Error::TruncatedImage)?,
            inode_bitmap_start: get_u32(image, 26).ok_or(Sysfs2Error::TruncatedImage)?,
            inode_bitmap_blocks: get_u32(image, 30).ok_or(Sysfs2Error::TruncatedImage)?,
            data_bitmap_start: get_u32(image, 34).ok_or(Sysfs2Error::TruncatedImage)?,
            data_bitmap_blocks: get_u32(image, 38).ok_or(Sysfs2Error::TruncatedImage)?,
            journal_start: get_u32(image, 42).ok_or(Sysfs2Error::TruncatedImage)?,
            journal_blocks: get_u32(image, 46).ok_or(Sysfs2Error::TruncatedImage)?,
            inode_table_start: get_u32(image, 50).ok_or(Sysfs2Error::TruncatedImage)?,
            inode_table_blocks: get_u32(image, 54).ok_or(Sysfs2Error::TruncatedImage)?,
            data_start: get_u32(image, 58).ok_or(Sysfs2Error::TruncatedImage)?,
            data_blocks: get_u32(image, 62).ok_or(Sysfs2Error::TruncatedImage)?,
            generation: get_u64(image, 66).ok_or(Sysfs2Error::TruncatedImage)?,
        };
        validate_layout(&sb)?;
        let required = usize::try_from(sb.total_blocks).ok()
            .and_then(|n| n.checked_mul(BLOCK_SIZE)).ok_or(Sysfs2Error::InvalidLayout)?;
        if image.len() != required { return Err(Sysfs2Error::TruncatedImage); }
        let mut fs = Self { image, superblock: sb };
        if !fs.bit_is_set(true, sb.root_inode)? { return Err(Sysfs2Error::InvalidInode); }
        let root = fs.inode(sb.root_inode)?;
        if !root.is_directory() { return Err(Sysfs2Error::InvalidInode); }
        fs.validate_integrity()?;
        Ok(fs)
    }

    /// Validate the complete inode graph, allocation maps, names and extents.
    /// This is deliberately allocation-free so it is usable by the no_std kernel.
    fn validate_integrity(&self) -> Result<(), Sysfs2Error> {
        let inode_capacity = self.superblock.inode_bitmap_blocks
            .checked_mul((BLOCK_SIZE * 8) as u32).ok_or(Sysfs2Error::InvalidLayout)?;
        for bit in self.superblock.inode_count..inode_capacity {
            if !self.padding_bit_is_set(true, bit)? { return Err(Sysfs2Error::InvalidInode); }
        }
        let data_capacity = self.superblock.data_bitmap_blocks
            .checked_mul((BLOCK_SIZE * 8) as u32).ok_or(Sysfs2Error::InvalidLayout)?;
        for bit in self.superblock.data_blocks..data_capacity {
            if !self.padding_bit_is_set(false, bit)? { return Err(Sysfs2Error::InvalidExtent); }
        }

        for index in 0..self.superblock.inode_count {
            let allocated = self.bit_is_set(true, index)?;
            let record = self.inode_record_offset(index)?;
            let bytes = self.image.get(record..record + INODE_SIZE).ok_or(Sysfs2Error::TruncatedImage)?;
            if !allocated {
                if bytes.iter().any(|byte| *byte != 0) { return Err(Sysfs2Error::InvalidInode); }
                continue;
            }

            let inode = self.inode(index)?;
            let name = inode.name_str().ok_or(Sysfs2Error::InvalidName)?;
            if name.is_empty() || name.as_bytes().iter().any(|byte| *byte == 0 || *byte == b'/')
                || (index != self.superblock.root_inode && (name == "." || name == "..")) {
                return Err(Sysfs2Error::InvalidName);
            }
            let name_len = name.len();
            if inode.name[name_len..].iter().any(|byte| *byte != 0) {
                return Err(Sysfs2Error::InvalidName);
            }

            // Every allocated extent must be fully marked and must not overlap
            // any earlier live inode's extent.
            let end = inode.first_block.checked_add(inode.block_count).ok_or(Sysfs2Error::InvalidExtent)?;
            for block in inode.first_block..end {
                if !self.bit_is_set(false, block)? { return Err(Sysfs2Error::InvalidExtent); }
            }
            for other_index in 0..index {
                if !self.bit_is_set(true, other_index)? { continue; }
                let other = self.inode(other_index)?;
                let other_end = other.first_block.checked_add(other.block_count).ok_or(Sysfs2Error::InvalidExtent)?;
                if inode.block_count != 0 && other.block_count != 0
                    && inode.first_block < other_end && other.first_block < end {
                    return Err(Sysfs2Error::InodeReferenced);
                }
            }

            if inode.is_directory() {
                let start = self.data_offset(inode.first_block)?;
                for slot in 0..inode.size / 4 {
                    let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
                    let child_index = get_u32(self.image, offset).ok_or(Sysfs2Error::InvalidInode)?;
                    if child_index >= self.superblock.inode_count
                        || child_index == self.superblock.root_inode
                        || child_index == index
                        || !self.bit_is_set(true, child_index)? {
                        return Err(Sysfs2Error::InvalidInode);
                    }
                    let child = self.inode(child_index)?;
                    for previous in 0..slot {
                        let previous_offset = start.checked_add(previous as usize * 4)
                            .ok_or(Sysfs2Error::InvalidExtent)?;
                        let previous_index = get_u32(self.image, previous_offset)
                            .ok_or(Sysfs2Error::InvalidInode)?;
                        let previous_child = self.inode(previous_index)?;
                        if previous_child.name_str() == child.name_str() {
                            return Err(Sysfs2Error::AlreadyExists);
                        }
                    }
                }
            }
        }

        // The data bitmap must describe exactly the union of live inode extents.
        for block in 0..self.superblock.data_blocks {
            let mut owned = false;
            for index in 0..self.superblock.inode_count {
                if !self.bit_is_set(true, index)? { continue; }
                let inode = self.inode(index)?;
                let end = inode.first_block.checked_add(inode.block_count).ok_or(Sysfs2Error::InvalidExtent)?;
                if inode.block_count != 0 && block >= inode.first_block && block < end {
                    owned = true;
                    break;
                }
            }
            if self.bit_is_set(false, block)? != owned { return Err(Sysfs2Error::InvalidExtent); }
        }

        // Every non-root inode has exactly one parent; root has none.
        for target in 0..self.superblock.inode_count {
            if !self.bit_is_set(true, target)? { continue; }
            let mut references = 0u32;
            for parent_index in 0..self.superblock.inode_count {
                if !self.bit_is_set(true, parent_index)? { continue; }
                let parent = self.inode(parent_index)?;
                if !parent.is_directory() { continue; }
                let start = self.data_offset(parent.first_block)?;
                for slot in 0..parent.size / 4 {
                    let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
                    if get_u32(self.image, offset) == Some(target) {
                        references = references.checked_add(1).ok_or(Sysfs2Error::InvalidInode)?;
                    }
                }
            }
            if target == self.superblock.root_inode {
                if references != 0 { return Err(Sysfs2Error::InodeReferenced); }
            } else if references != 1 {
                return Err(Sysfs2Error::InodeReferenced);
            }
        }

        // Unique parentage alone permits disconnected cycles. Follow each
        // parent chain and require it to terminate at the root within N hops.
        for target in 0..self.superblock.inode_count {
            if target == self.superblock.root_inode || !self.bit_is_set(true, target)? { continue; }
            let mut current = target;
            let mut reached_root = false;
            for _ in 0..self.superblock.inode_count {
                let mut parent_of_current = None;
                for parent_index in 0..self.superblock.inode_count {
                    if !self.bit_is_set(true, parent_index)? { continue; }
                    let parent = self.inode(parent_index)?;
                    if !parent.is_directory() { continue; }
                    let start = self.data_offset(parent.first_block)?;
                    for slot in 0..parent.size / 4 {
                        let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
                        if get_u32(self.image, offset) == Some(current) {
                            parent_of_current = Some(parent_index);
                        }
                    }
                }
                let parent = parent_of_current.ok_or(Sysfs2Error::InodeReferenced)?;
                if parent == self.superblock.root_inode {
                    reached_root = true;
                    break;
                }
                current = parent;
            }
            if !reached_root { return Err(Sysfs2Error::InodeReferenced); }
        }
        Ok(())
    }

    pub fn inode(&self, index: u32) -> Result<Sysfs2Inode, Sysfs2Error> {
        if index >= self.superblock.inode_count || !self.bit_is_set(true, index)? {
            return Err(Sysfs2Error::NotFound);
        }
        let offset = (self.superblock.inode_table_start as usize).checked_mul(BLOCK_SIZE)
            .and_then(|v| v.checked_add(index as usize * INODE_SIZE)).ok_or(Sysfs2Error::InvalidLayout)?;
        let record = self.image.get(offset..offset + INODE_SIZE).ok_or(Sysfs2Error::TruncatedImage)?;
        let mode = get_u16(record, 0).ok_or(Sysfs2Error::InvalidInode)?;
        let size = get_u32(record, 2).ok_or(Sysfs2Error::InvalidInode)?;
        let first_block = get_u32(record, 6).ok_or(Sysfs2Error::InvalidInode)?;
        let block_count = get_u32(record, 10).ok_or(Sysfs2Error::InvalidInode)?;
        if mode & !DIRECTORY_FLAG != 0 { return Err(Sysfs2Error::InvalidInode); }
        let name: [u8; NAME_SIZE] = record[14..60].try_into().map_err(|_| Sysfs2Error::InvalidInode)?;
        let inode = Sysfs2Inode { index, mode, size, first_block, block_count, name };
        let needed = size.checked_add(511).ok_or(Sysfs2Error::InvalidInode)? / 512;
        if needed > block_count || first_block.checked_add(block_count).filter(|end| *end <= self.superblock.data_blocks).is_none() {
            return Err(Sysfs2Error::InvalidExtent);
        }
        if inode.is_directory() && size % 4 != 0 { return Err(Sysfs2Error::InvalidInode); }
        Ok(inode)
    }

    pub fn allocate_inode(&mut self) -> Result<u32, Sysfs2Error> {
        for index in 0..self.superblock.inode_count {
            if !self.bit_is_set(true, index)? {
                let record = self.inode_record_offset(index)?;
                self.image.get_mut(record..record + INODE_SIZE)
                    .ok_or(Sysfs2Error::TruncatedImage)?.fill(0);
                self.set_bit(true, index, true)?;
                return Ok(index);
            }
        }
        Err(Sysfs2Error::NoFreeInode)
    }

    /// Reserve a first-fit contiguous data extent. A zero-block request returns
    /// (0, 0) and does not reserve block zero.
    pub fn allocate_extent(&mut self, blocks: u32) -> Result<(u32, u32), Sysfs2Error> {
        if blocks == 0 { return Ok((0, 0)); }
        if blocks > self.superblock.data_blocks { return Err(Sysfs2Error::NoContiguousExtent); }
        let mut run_start = 0;
        let mut run_len = 0;
        for index in 0..self.superblock.data_blocks {
            if !self.bit_is_set(false, index)? {
                if run_len == 0 { run_start = index; }
                run_len += 1;
                if run_len == blocks {
                    for block in run_start..run_start + blocks { self.set_bit(false, block, true)?; }
                    return Ok((run_start, blocks));
                }
            } else { run_len = 0; }
        }
        Err(Sysfs2Error::NoContiguousExtent)
    }

    /// Create an empty file as a child of an existing directory.
    /// The parent directory grows automatically when its current extent is full.
    pub fn create_file(&mut self, parent_index: u32, name: &str) -> Result<u32, Sysfs2Error> {
        self.create_node(parent_index, name, 0)
    }

    /// Find a direct child by its exact UTF-8 name.
    pub fn lookup_child(&self, parent_index: u32, name: &str) -> Result<u32, Sysfs2Error> {
        let parent = self.inode(parent_index)?;
        if !parent.is_directory() { return Err(Sysfs2Error::NotADirectory); }
        let start = self.data_offset(parent.first_block)?;
        for slot in 0..parent.size / 4 {
            let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
            let child = get_u32(self.image, offset).ok_or(Sysfs2Error::InvalidInode)?;
            if self.inode(child)?.name_str() == Some(name) {
                return Ok(child);
            }
        }
        Err(Sysfs2Error::NotFound)
    }

    /// Read directory names as newline-separated entries from a stable entry index.
    pub fn read_dir_at(&self, directory_index: u32, start_entry: usize, out: &mut [u8]) -> Result<(usize, usize), Sysfs2Error> {
        let directory = self.inode(directory_index)?;
        if !directory.is_directory() { return Err(Sysfs2Error::NotADirectory); }
        let data_start = self.data_offset(directory.first_block)?;
        let mut entry = start_entry;
        let mut written = 0usize;
        while entry < (directory.size / 4) as usize {
            let offset = data_start.checked_add(entry.checked_mul(4).ok_or(Sysfs2Error::InvalidExtent)?)
                .ok_or(Sysfs2Error::InvalidExtent)?;
            let child_index = get_u32(self.image, offset).ok_or(Sysfs2Error::InvalidInode)?;
            let child = self.inode(child_index)?;
            let name = child.name_str().ok_or(Sysfs2Error::InvalidName)?;
            let needed = name.len().checked_add(1).ok_or(Sysfs2Error::FileTooLarge)?;
            if needed > out.len().saturating_sub(written) {
                if written == 0 { return Err(Sysfs2Error::BufferTooSmall); }
                break;
            }
            out[written..written + name.len()].copy_from_slice(name.as_bytes());
            out[written + name.len()] = b'\n';
            written += needed;
            entry += 1;
        }
        Ok((written, entry))
    }

    /// Create a file, reserve its data extent, and populate it as one in-memory
    /// operation. On any error the complete image is restored to its prior state.
    /// Disk durability is provided separately by sysfs2_journal::persist_mutation.
    pub fn create_file_with_data(
        &mut self,
        parent_index: u32,
        name: &str,
        data: &[u8],
    ) -> Result<u32, Sysfs2Error> {
        let backup = alloc::vec::Vec::from(&*self.image);
        let previous_superblock = self.superblock;
        let result = (|| {
            let inode_index = self.create_file(parent_index, name)?;
            let blocks = u32::try_from(data.len())
                .map_err(|_| Sysfs2Error::FileTooLarge)?
                .checked_add(BLOCK_SIZE as u32 - 1)
                .ok_or(Sysfs2Error::FileTooLarge)? / BLOCK_SIZE as u32;
            let (first, count) = self.allocate_extent(blocks)?;
            let record = self.inode_record_offset(inode_index)?;
            put_u32(self.image, record + 6, first)?;
            put_u32(self.image, record + 10, count)?;
            self.write_file_at(inode_index, 0, data)?;
            self.validate_integrity()?;
            Ok(inode_index)
        })();
        if result.is_err() {
            self.image.copy_from_slice(&backup);
            self.superblock = previous_superblock;
        }
        result
    }

    /// Create an empty directory as a child of an existing directory.
    pub fn create_dir(&mut self, parent_index: u32, name: &str) -> Result<u32, Sysfs2Error> {
        self.create_node(parent_index, name, DIRECTORY_FLAG)
    }

    fn create_node(&mut self, parent_index: u32, name: &str, mode: u16) -> Result<u32, Sysfs2Error> {
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty() || name_bytes.len() > NAME_SIZE
            || name == "." || name == ".."
            || name_bytes.iter().any(|b| *b == 0 || *b == b'/')
            || core::str::from_utf8(name_bytes).is_err() {
            return Err(Sysfs2Error::InvalidName);
        }

        let parent = self.inode(parent_index)?;
        if !parent.is_directory() { return Err(Sysfs2Error::NotADirectory); }
        let new_size = parent.size.checked_add(4).ok_or(Sysfs2Error::FileTooLarge)?;
        let capacity = parent.block_count.checked_mul(BLOCK_SIZE as u32)
            .ok_or(Sysfs2Error::InvalidExtent)?;
        let parent_data = self.data_offset(parent.first_block)?;

        for slot in 0..(parent.size / 4) {
            let entry_offset = parent_data.checked_add(slot as usize * 4)
                .ok_or(Sysfs2Error::InvalidExtent)?;
            let child_index = get_u32(self.image, entry_offset).ok_or(Sysfs2Error::InvalidInode)?;
            let child = self.inode(child_index)?;
            if child.name_str() == Some(name) { return Err(Sysfs2Error::AlreadyExists); }
        }

        let mut child_index = None;
        for index in 0..self.superblock.inode_count {
            if !self.bit_is_set(true, index)? {
                child_index = Some(index);
                break;
            }
        }
        let child_index = child_index.ok_or(Sysfs2Error::NoFreeInode)?;
        let child_record = self.inode_record_offset(child_index)?;
        if self.image.get(child_record..child_record + INODE_SIZE).is_none() {
            return Err(Sysfs2Error::TruncatedImage);
        }
        // Grow the parent only after all name/inode checks have succeeded.
        if new_size > capacity {
            self.grow_directory(parent_index, new_size)?;
        }
        let refreshed_parent = self.inode(parent_index)?;
        let parent_data = self.data_offset(refreshed_parent.first_block)?;
        let parent_entry_offset = parent_data.checked_add(refreshed_parent.size as usize)
            .ok_or(Sysfs2Error::InvalidExtent)?;
        let parent_entry_end = parent_entry_offset.checked_add(4)
            .ok_or(Sysfs2Error::InvalidExtent)?;
        if self.image.get(parent_entry_offset..parent_entry_end).is_none() {
            return Err(Sysfs2Error::InvalidExtent);
        }
        // All remaining operations are bounded by the validated image.
        let allocated = self.allocate_inode()?;
        if allocated != child_index { return Err(Sysfs2Error::InvalidInode); }
        let record = self.image.get_mut(child_record..child_record + INODE_SIZE)
            .ok_or(Sysfs2Error::TruncatedImage)?;
        record.fill(0);
        record[0..2].copy_from_slice(&mode.to_le_bytes());
        record[14..14 + name_bytes.len()].copy_from_slice(name_bytes);
        self.image[parent_entry_offset..parent_entry_end]
            .copy_from_slice(&child_index.to_le_bytes());
        let parent_record = self.inode_record_offset(parent_index)?;
        put_u32(self.image, parent_record + 2, parent.size + 4)?;
        Ok(child_index)
    }

    /// Grow a directory by relocating its contiguous entry array.
    /// Allocation and all bounds checks happen before the inode is switched.
    fn grow_directory(&mut self, inode_index: u32, required_bytes: u32) -> Result<(), Sysfs2Error> {
        let inode = self.inode(inode_index)?;
        if !inode.is_directory() { return Err(Sysfs2Error::NotADirectory); }
        let required_blocks = required_bytes.checked_add(BLOCK_SIZE as u32 - 1)
            .ok_or(Sysfs2Error::FileTooLarge)? / BLOCK_SIZE as u32;
        if required_blocks <= inode.block_count { return Ok(()); }
        self.validate_extent_reclaimable(inode)?;
        let (new_first, new_count) = self.allocate_extent(required_blocks)?;
        let old_start = self.data_offset(inode.first_block)?;
        let old_len = inode.block_count as usize * BLOCK_SIZE;
        let new_start = self.data_offset(new_first)?;
        let new_len = new_count as usize * BLOCK_SIZE;
        let record = self.inode_record_offset(inode_index)?;
        if self.image.get(old_start..old_start.checked_add(old_len).ok_or(Sysfs2Error::InvalidExtent)?).is_none()
            || self.image.get(new_start..new_start.checked_add(new_len).ok_or(Sysfs2Error::InvalidExtent)?).is_none()
            || self.image.get(record..record + INODE_SIZE).is_none() {
            for block in new_first..new_first + new_count { self.set_bit(false, block, false)?; }
            return Err(Sysfs2Error::InvalidExtent);
        }
        self.image.copy_within(old_start..old_start + old_len, new_start);
        put_u32(self.image, record + 6, new_first)?;
        put_u32(self.image, record + 10, new_count)?;
        for block in inode.first_block..inode.first_block + inode.block_count {
            self.set_bit(false, block, false)?;
        }
        Ok(())
    }

    /// Remove a regular file by name. The file's inode and extent are reclaimed
    /// only after its parent entry and allocation invariants have been checked.
    pub fn remove_file(&mut self, parent_index: u32, name: &str) -> Result<(), Sysfs2Error> {
        self.remove_child(parent_index, name, false)
    }

    /// Remove an empty directory. Non-empty directories are never recursive.
    pub fn remove_empty_dir(&mut self, parent_index: u32, name: &str) -> Result<(), Sysfs2Error> {
        self.remove_child(parent_index, name, true)
    }

    fn remove_child(&mut self, parent_index: u32, name: &str, expect_directory: bool) -> Result<(), Sysfs2Error> {
        let parent = self.inode(parent_index)?;
        if !parent.is_directory() { return Err(Sysfs2Error::NotADirectory); }
        let parent_start = self.data_offset(parent.first_block)?;
        let mut found = None;
        for slot in 0..parent.size / 4 {
            let offset = parent_start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
            let child_index = get_u32(self.image, offset).ok_or(Sysfs2Error::InvalidInode)?;
            let child = self.inode(child_index)?;
            if child.name_str() == Some(name) {
                found = Some((slot, child));
                break;
            }
        }
        let (slot, child) = found.ok_or(Sysfs2Error::NotFound)?;
        if child.is_directory() != expect_directory {
            return Err(if child.is_directory() { Sysfs2Error::IsDirectory } else { Sysfs2Error::NotADirectory });
        }
        if child.index == self.superblock.root_inode { return Err(Sysfs2Error::RootInode); }
        if child.is_directory() && child.size != 0 { return Err(Sysfs2Error::DirectoryNotEmpty); }
        self.ensure_single_parent_reference(child.index, parent_index, slot)?;

        // Reject aliased, unallocated, or multiply-owned extents before mutation.
        self.validate_extent_reclaimable(child)?;
        let child_record = self.inode_record_offset(child.index)?;
        let parent_record = self.inode_record_offset(parent_index)?;
        let entries_start = parent_start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
        let entries_end = parent_start.checked_add(parent.size as usize).ok_or(Sysfs2Error::InvalidExtent)?;
        if self.image.get(child_record..child_record + INODE_SIZE).is_none()
            || self.image.get(parent_record..parent_record + INODE_SIZE).is_none()
            || self.image.get(entries_start..entries_end).is_none() {
            return Err(Sysfs2Error::InvalidExtent);
        }
        // Compact the directory first; no fallible operation remains afterward.
        let next_entry = entries_start + 4;
        if next_entry < entries_end {
            self.image.copy_within(next_entry..entries_end, entries_start);
        }
        put_u32(self.image, entries_end - 4, 0)?;
        put_u32(self.image, parent_record + 2, parent.size - 4)?;
        self.image[child_record..child_record + INODE_SIZE].fill(0);
        self.set_bit(true, child.index, false)?;
        for block in child.first_block..child.first_block + child.block_count {
            self.set_bit(false, block, false)?;
        }
        Ok(())
    }

    /// Release an unreferenced inode. Root and non-empty directories are protected.
    pub fn free_inode(&mut self, index: u32) -> Result<(), Sysfs2Error> {
        let inode = self.inode(index)?;
        if index == self.superblock.root_inode { return Err(Sysfs2Error::RootInode); }
        if inode.is_directory() && inode.size != 0 { return Err(Sysfs2Error::DirectoryNotEmpty); }
        self.ensure_inode_unreferenced(index)?;
        self.validate_extent_reclaimable(inode)?;
        let record = self.inode_record_offset(index)?;
        self.image.get_mut(record..record + INODE_SIZE).ok_or(Sysfs2Error::TruncatedImage)?.fill(0);
        self.set_bit(true, index, false)?;
        for block in inode.first_block..inode.first_block + inode.block_count {
            self.set_bit(false, block, false)?;
        }
        Ok(())
    }

    /// Free a data extent only when every block is allocated and no live inode
    /// references any part of it.
    pub fn free_extent(&mut self, first_block: u32, block_count: u32) -> Result<(), Sysfs2Error> {
        if block_count == 0 { return Ok(()); }
        let end = first_block.checked_add(block_count).filter(|end| *end <= self.superblock.data_blocks)
            .ok_or(Sysfs2Error::InvalidExtent)?;
        for block in first_block..end {
            if !self.bit_is_set(false, block)? { return Err(Sysfs2Error::InvalidExtent); }
        }
        for index in 0..self.superblock.inode_count {
            if self.bit_is_set(true, index)? {
                let inode = self.inode(index)?;
                let inode_end = inode.first_block.checked_add(inode.block_count).ok_or(Sysfs2Error::InvalidExtent)?;
                if inode.block_count != 0 && first_block < inode_end && inode.first_block < end {
                    return Err(Sysfs2Error::InodeReferenced);
                }
            }
        }
        for block in first_block..end { self.set_bit(false, block, false)?; }
        Ok(())
    }

    fn ensure_single_parent_reference(&self, target: u32, expected_parent: u32, expected_slot: u32) -> Result<(), Sysfs2Error> {
        let mut references = 0u32;
        for index in 0..self.superblock.inode_count {
            if !self.bit_is_set(true, index)? { continue; }
            let directory = self.inode(index)?;
            if !directory.is_directory() { continue; }
            let start = self.data_offset(directory.first_block)?;
            for slot in 0..directory.size / 4 {
                let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
                if get_u32(self.image, offset) == Some(target) {
                    references = references.checked_add(1).ok_or(Sysfs2Error::InvalidInode)?;
                    if index != expected_parent || slot != expected_slot {
                        return Err(Sysfs2Error::InodeReferenced);
                    }
                }
            }
        }
        if references == 1 { Ok(()) } else { Err(Sysfs2Error::InodeReferenced) }
    }

    fn ensure_inode_unreferenced(&self, target: u32) -> Result<(), Sysfs2Error> {
        for index in 0..self.superblock.inode_count {
            if !self.bit_is_set(true, index)? { continue; }
            let directory = self.inode(index)?;
            if !directory.is_directory() { continue; }
            let start = self.data_offset(directory.first_block)?;
            for slot in 0..directory.size / 4 {
                let offset = start.checked_add(slot as usize * 4).ok_or(Sysfs2Error::InvalidExtent)?;
                if get_u32(self.image, offset) == Some(target) { return Err(Sysfs2Error::InodeReferenced); }
            }
        }
        Ok(())
    }

    fn validate_extent_reclaimable(&self, inode: Sysfs2Inode) -> Result<(), Sysfs2Error> {
        let end = inode.first_block.checked_add(inode.block_count)
            .filter(|end| *end <= self.superblock.data_blocks).ok_or(Sysfs2Error::InvalidExtent)?;
        for block in inode.first_block..end {
            if !self.bit_is_set(false, block)? { return Err(Sysfs2Error::InvalidExtent); }
        }
        for index in 0..self.superblock.inode_count {
            if index == inode.index || !self.bit_is_set(true, index)? { continue; }
            let other = self.inode(index)?;
            let other_end = other.first_block.checked_add(other.block_count).ok_or(Sysfs2Error::InvalidExtent)?;
            if inode.block_count != 0 && other.block_count != 0
                && inode.first_block < other_end && other.first_block < end {
                return Err(Sysfs2Error::InodeReferenced);
            }
        }
        Ok(())
    }

    pub fn read_file_at(&self, inode: &Sysfs2Inode, offset: usize, out: &mut [u8]) -> Result<usize, Sysfs2Error> {
        if inode.is_directory() { return Err(Sysfs2Error::IsDirectory); }
        let start = offset.min(inode.size as usize);
        let count = out.len().min(inode.size as usize - start);
        let base = self.data_offset(inode.first_block)?;
        let begin = base.checked_add(start).ok_or(Sysfs2Error::InvalidExtent)?;
        let end = begin.checked_add(count).ok_or(Sysfs2Error::InvalidExtent)?;
        out[..count].copy_from_slice(self.image.get(begin..end).ok_or(Sysfs2Error::InvalidExtent)?);
        Ok(count)
    }

    /// Write bytes and grow the file's contiguous extent when required.
    /// The previous extent remains allocated until its contents have been copied
    /// and the inode points at the replacement extent. Any error restores the image.
    pub fn write_file_at_growing(&mut self, inode_index: u32, offset: usize, bytes: &[u8]) -> Result<usize, Sysfs2Error> {
        let backup = alloc::vec::Vec::from(&*self.image);
        let previous_superblock = self.superblock;
        let result = (|| {
            let inode = self.inode(inode_index)?;
            if inode.is_directory() { return Err(Sysfs2Error::IsDirectory); }
            let end = offset.checked_add(bytes.len()).ok_or(Sysfs2Error::FileTooLarge)?;
            if end > u32::MAX as usize { return Err(Sysfs2Error::FileTooLarge); }
            let required = (end as u32).checked_add(511).ok_or(Sysfs2Error::FileTooLarge)? / 512;
            if required > inode.block_count {
                let (new_first, new_count) = self.allocate_extent(required)?;
                let new_start = self.data_offset(new_first)?;
                let new_len = (new_count as usize).checked_mul(BLOCK_SIZE).ok_or(Sysfs2Error::InvalidExtent)?;
                self.image.get_mut(new_start..new_start.checked_add(new_len).ok_or(Sysfs2Error::InvalidExtent)?)
                    .ok_or(Sysfs2Error::InvalidExtent)?.fill(0);
                if inode.size != 0 {
                    let old_start = self.data_offset(inode.first_block)?;
                    let old_end = old_start.checked_add(inode.size as usize).ok_or(Sysfs2Error::InvalidExtent)?;
                    let old_bytes = self.image.get(old_start..old_end).ok_or(Sysfs2Error::InvalidExtent)?.to_vec();
                    self.image.get_mut(new_start..new_start + old_bytes.len())
                        .ok_or(Sysfs2Error::InvalidExtent)?.copy_from_slice(&old_bytes);
                }
                let record = self.inode_record_offset(inode_index)?;
                put_u32(self.image, record + 6, new_first)?;
                put_u32(self.image, record + 10, new_count)?;
                for block in inode.first_block..inode.first_block.checked_add(inode.block_count).ok_or(Sysfs2Error::InvalidExtent)? {
                    self.set_bit(false, block, false)?;
                }
            }
            let count = self.write_file_at(inode_index, offset, bytes)?;
            self.validate_integrity()?;
            Ok(count)
        })();
        if result.is_err() {
            self.image.copy_from_slice(&backup);
            self.superblock = previous_superblock;
        }
        result
    }

    pub fn write_file_at(&mut self, inode_index: u32, offset: usize, bytes: &[u8]) -> Result<usize, Sysfs2Error> {
        let inode = self.inode(inode_index)?;
        if inode.is_directory() { return Err(Sysfs2Error::IsDirectory); }
        let end = offset.checked_add(bytes.len()).ok_or(Sysfs2Error::FileTooLarge)?;
        if end > u32::MAX as usize { return Err(Sysfs2Error::FileTooLarge); }
        let required = (end as u32).checked_add(511).ok_or(Sysfs2Error::FileTooLarge)? / 512;
        if required > inode.block_count { return Err(Sysfs2Error::NoContiguousExtent); }
        let data_start = self.data_offset(inode.first_block)?;
        if offset > inode.size as usize {
            let gap_start = data_start.checked_add(inode.size as usize).ok_or(Sysfs2Error::InvalidExtent)?;
            let gap_end = data_start.checked_add(offset).ok_or(Sysfs2Error::InvalidExtent)?;
            self.image.get_mut(gap_start..gap_end).ok_or(Sysfs2Error::InvalidExtent)?.fill(0);
        }
        let start = data_start.checked_add(offset).ok_or(Sysfs2Error::InvalidExtent)?;
        let finish = start.checked_add(bytes.len()).ok_or(Sysfs2Error::InvalidExtent)?;
        self.image.get_mut(start..finish).ok_or(Sysfs2Error::InvalidExtent)?.copy_from_slice(bytes);
        if end > inode.size as usize {
            let record = self.inode_record_offset(inode_index)?;
            put_u32(self.image, record + 2, end as u32)?;
        }
        Ok(bytes.len())
    }

    pub fn truncate_file(&mut self, inode_index: u32, size: u32) -> Result<(), Sysfs2Error> {
        let inode = self.inode(inode_index)?;
        if inode.is_directory() { return Err(Sysfs2Error::IsDirectory); }
        let needed = size.checked_add(511).ok_or(Sysfs2Error::FileTooLarge)? / 512;
        if needed > inode.block_count { return Err(Sysfs2Error::NoContiguousExtent); }
        let data_start = self.data_offset(inode.first_block)?;
        let old_size = inode.size as usize;
        let new_size = size as usize;
        let record = self.inode_record_offset(inode_index)?;
        if size == 0 {
            let clear_end = if old_size != 0 {
                let end = data_start.checked_add(old_size).ok_or(Sysfs2Error::InvalidExtent)?;
                if self.image.get(data_start..end).is_none() {
                    return Err(Sysfs2Error::InvalidExtent);
                }
                Some(end)
            } else {
                None
            };
            put_u32(self.image, record + 2, 0)?;
            put_u32(self.image, record + 6, 0)?;
            put_u32(self.image, record + 10, 0)?;
            if inode.block_count != 0 {
                if let Err(error) = self.free_extent(inode.first_block, inode.block_count) {
                    put_u32(self.image, record + 2, inode.size)?;
                    put_u32(self.image, record + 6, inode.first_block)?;
                    put_u32(self.image, record + 10, inode.block_count)?;
                    return Err(error);
                }
            }
            if let Some(end) = clear_end {
                self.image.get_mut(data_start..end).ok_or(Sysfs2Error::InvalidExtent)?.fill(0);
            }
            return Ok(());
        }
        if new_size != old_size {
            let clear_start = data_start.checked_add(core::cmp::min(old_size, new_size)).ok_or(Sysfs2Error::InvalidExtent)?;
            let clear_end = data_start.checked_add(core::cmp::max(old_size, new_size)).ok_or(Sysfs2Error::InvalidExtent)?;
            self.image.get_mut(clear_start..clear_end).ok_or(Sysfs2Error::InvalidExtent)?.fill(0);
        }
        put_u32(self.image, record + 2, size)
    }

    fn inode_record_offset(&self, index: u32) -> Result<usize, Sysfs2Error> {
        (self.superblock.inode_table_start as usize).checked_mul(BLOCK_SIZE)
            .and_then(|v| v.checked_add(index as usize * INODE_SIZE)).ok_or(Sysfs2Error::InvalidLayout)
    }
    fn data_offset(&self, block: u32) -> Result<usize, Sysfs2Error> {
        if block > self.superblock.data_blocks { return Err(Sysfs2Error::InvalidExtent); }
        (self.superblock.data_start as usize).checked_mul(BLOCK_SIZE)
            .and_then(|v| v.checked_add(block as usize * BLOCK_SIZE)).ok_or(Sysfs2Error::InvalidExtent)
    }
    fn padding_bit_is_set(&self, inode: bool, index: u32) -> Result<bool, Sysfs2Error> {
        let (start, count) = if inode {
            (self.superblock.inode_bitmap_start, self.superblock.inode_bitmap_blocks)
        } else {
            (self.superblock.data_bitmap_start, self.superblock.data_bitmap_blocks)
        };
        if index >= count.checked_mul((BLOCK_SIZE * 8) as u32).ok_or(Sysfs2Error::InvalidLayout)? {
            return Err(Sysfs2Error::InvalidLayout);
        }
        let byte = index as usize / 8;
        let offset = (start as usize).checked_mul(BLOCK_SIZE)
            .and_then(|value| value.checked_add(byte)).ok_or(Sysfs2Error::InvalidLayout)?;
        Ok(self.image.get(offset).ok_or(Sysfs2Error::TruncatedImage)? & (1 << (index % 8)) != 0)
    }

    fn bit_is_set(&self, inode: bool, index: u32) -> Result<bool, Sysfs2Error> {
        let (start, count, limit) = if inode {
            (self.superblock.inode_bitmap_start, self.superblock.inode_bitmap_blocks, self.superblock.inode_count)
        } else {
            (self.superblock.data_bitmap_start, self.superblock.data_bitmap_blocks, self.superblock.data_blocks)
        };
        if index >= limit { return Err(Sysfs2Error::InvalidLayout); }
        let byte = index as usize / 8;
        let offset = (start as usize).checked_mul(BLOCK_SIZE).and_then(|v| v.checked_add(byte)).ok_or(Sysfs2Error::InvalidLayout)?;
        if byte >= count as usize * BLOCK_SIZE { return Err(Sysfs2Error::InvalidLayout); }
        Ok(self.image.get(offset).ok_or(Sysfs2Error::TruncatedImage)? & (1 << (index % 8)) != 0)
    }
    fn set_bit(&mut self, inode: bool, index: u32, value: bool) -> Result<(), Sysfs2Error> {
        let (start, count, limit) = if inode {
            (self.superblock.inode_bitmap_start, self.superblock.inode_bitmap_blocks, self.superblock.inode_count)
        } else {
            (self.superblock.data_bitmap_start, self.superblock.data_bitmap_blocks, self.superblock.data_blocks)
        };
        if index >= limit { return Err(Sysfs2Error::InvalidLayout); }
        let byte = index as usize / 8;
        if byte >= count as usize * BLOCK_SIZE { return Err(Sysfs2Error::InvalidLayout); }
        let offset = (start as usize).checked_mul(BLOCK_SIZE).and_then(|v| v.checked_add(byte)).ok_or(Sysfs2Error::InvalidLayout)?;
        let mask = 1u8 << (index % 8);
        let target = self.image.get_mut(offset).ok_or(Sysfs2Error::TruncatedImage)?;
        if value { *target |= mask; } else { *target &= !mask; }
        Ok(())
    }
}

fn validate_layout(sb: &Sysfs2Superblock) -> Result<(), Sysfs2Error> {
    let ceil = |n: u32, per: u32| n.checked_add(per - 1).map(|v| v / per).ok_or(Sysfs2Error::InvalidLayout);
    if sb.total_blocks == 0 || sb.inode_count == 0 || sb.root_inode >= sb.inode_count || sb.journal_blocks != JOURNAL_BLOCKS {
        return Err(Sysfs2Error::InvalidLayout);
    }
    if sb.inode_bitmap_blocks < ceil(sb.inode_count, 4096)?
        || sb.data_bitmap_blocks < ceil(sb.data_blocks, 4096)?
        || sb.inode_table_blocks < ceil(sb.inode_count.checked_mul(64).ok_or(Sysfs2Error::InvalidLayout)?, 512)? {
        return Err(Sysfs2Error::InvalidLayout);
    }
    let expected_data_bitmap = sb.inode_bitmap_start.checked_add(sb.inode_bitmap_blocks).ok_or(Sysfs2Error::InvalidLayout)?;
    let expected_journal = sb.data_bitmap_start.checked_add(sb.data_bitmap_blocks).ok_or(Sysfs2Error::InvalidLayout)?;
    let expected_table = sb.journal_start.checked_add(JOURNAL_BLOCKS).ok_or(Sysfs2Error::InvalidLayout)?;
    let expected_data = sb.inode_table_start.checked_add(sb.inode_table_blocks).ok_or(Sysfs2Error::InvalidLayout)?;
    let end_data = sb.data_start.checked_add(sb.data_blocks).ok_or(Sysfs2Error::InvalidLayout)?;
    if sb.inode_bitmap_start != 1 || sb.data_bitmap_start != expected_data_bitmap
        || sb.journal_start != expected_journal || sb.inode_table_start != expected_table
        || sb.data_start != expected_data || end_data != sb.total_blocks {
        return Err(Sysfs2Error::InvalidLayout);
    }
    Ok(())
}
fn get_u16(b: &[u8], o: usize) -> Option<u16> { Some(u16::from_le_bytes(b.get(o..o+2)?.try_into().ok()?)) }
fn get_u32(b: &[u8], o: usize) -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o+4)?.try_into().ok()?)) }
fn get_u64(b: &[u8], o: usize) -> Option<u64> { Some(u64::from_le_bytes(b.get(o..o+8)?.try_into().ok()?)) }
fn put_u32(b: &mut [u8], o: usize, v: u32) -> Result<(), Sysfs2Error> {
    b.get_mut(o..o+4).ok_or(Sysfs2Error::TruncatedImage)?.copy_from_slice(&v.to_le_bytes()); Ok(())
}
fn crc32_sector(data: &[u8], zero_range_start: Option<usize>) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for (i, byte) in data.iter().enumerate() {
        let value = if zero_range_start.is_some_and(|s| i >= s && i < s + 4) { 0 } else { *byte };
        crc ^= value as u32;
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }; }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn image(inodes: u32, blocks: u32) -> Vec<u8> {
        let ib = (inodes + 4095) / 4096;
        let db = (blocks + 4095) / 4096;
        let it = (inodes * 64 + 511) / 512;
        let ibs = 1;
        let dbs = ibs + ib;
        let js = dbs + db;
        let its = js + JOURNAL_BLOCKS;
        let ds = its + it;
        let total = ds + blocks;
        let mut v = vec![0u8; total as usize * 512];
        v[0..6].copy_from_slice(b"SYSFS2");
        put_u32(&mut v, 6, 2).unwrap(); put_u32(&mut v, 10, 512).unwrap();
        put_u32(&mut v, 14, total).unwrap(); put_u32(&mut v, 18, inodes).unwrap();
        put_u32(&mut v, 22, 0).unwrap(); put_u32(&mut v, 26, ibs).unwrap();
        put_u32(&mut v, 30, ib).unwrap(); put_u32(&mut v, 34, dbs).unwrap();
        put_u32(&mut v, 38, db).unwrap(); put_u32(&mut v, 42, js).unwrap();
        put_u32(&mut v, 46, JOURNAL_BLOCKS).unwrap(); put_u32(&mut v, 50, its).unwrap();
        put_u32(&mut v, 54, it).unwrap(); put_u32(&mut v, 58, ds).unwrap();
        put_u32(&mut v, 62, blocks).unwrap();
        v[ibs as usize * 512] = 1;
        // Bitmap padding bits are reserved and therefore set to one.
        for bit in inodes..ib * 4096 {
            let offset = ibs as usize * 512 + bit as usize / 8;
            v[offset] |= 1 << (bit % 8);
        }
        for bit in blocks..db * 4096 {
            let offset = dbs as usize * 512 + bit as usize / 8;
            v[offset] |= 1 << (bit % 8);
        }
        let root = its as usize * 512;
        put_u16(&mut v, root, DIRECTORY_FLAG).unwrap();
        v[root + 14..root + 18].copy_from_slice(b"root");
        let crc = crc32_sector(&v[..512], Some(SUPERBLOCK_CHECKSUM_OFFSET));
        put_u32(&mut v, SUPERBLOCK_CHECKSUM_OFFSET, crc).unwrap();
        v
    }

    fn put_u16(b: &mut [u8], o: usize, v: u16) -> Result<(), Sysfs2Error> {
        b.get_mut(o..o+2).ok_or(Sysfs2Error::TruncatedImage)?.copy_from_slice(&v.to_le_bytes()); Ok(())
    }

    #[test]
    fn validates_exact_layout_and_root_inode() {
        let mut bytes = image(8, 16);
        let fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.superblock.inode_count, 8);
        assert!(fs.inode(0).unwrap().is_directory());
    }

    #[test]
    fn rejects_unowned_allocated_data_blocks() {
        let mut bytes = image(8, 16);
        let data_bitmap = 2 * BLOCK_SIZE;
        bytes[data_bitmap] |= 1 << 3;
        let crc = crc32_sector(&bytes[..BLOCK_SIZE], Some(SUPERBLOCK_CHECKSUM_OFFSET));
        put_u32(&mut bytes, SUPERBLOCK_CHECKSUM_OFFSET, crc).unwrap();
        assert_eq!(SimpleFs2Mut::parse(&mut bytes).err(), Some(Sysfs2Error::InvalidExtent));
    }

    #[test]
    fn rejects_allocated_inode_with_invalid_parent_graph() {
        let mut bytes = image(8, 16);
        let inode_table = 13 * BLOCK_SIZE;
        let bitmap = BLOCK_SIZE;
        bytes[bitmap] |= 1 << 1;
        put_u16(&mut bytes, inode_table + INODE_SIZE, 0).unwrap();
        bytes[inode_table + INODE_SIZE + 14..inode_table + INODE_SIZE + 18].copy_from_slice(b"file");
        assert_eq!(SimpleFs2Mut::parse(&mut bytes).err(), Some(Sysfs2Error::InodeReferenced));
    }

    #[test]
    fn rejects_corrupt_superblock_checksum() {
        let mut bytes = image(8, 16);
        bytes[100] ^= 1;
        assert_eq!(SimpleFs2Mut::parse(&mut bytes).err(), Some(Sysfs2Error::BadChecksum));
    }

    #[test]
    fn allocates_unique_inode_and_contiguous_extents() {
        let mut bytes = image(8, 16);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.allocate_inode(), Ok(1));
        assert_eq!(fs.allocate_extent(3), Ok((0, 3)));
        assert_eq!(fs.allocate_extent(2), Ok((3, 2)));
    }

    #[test]
    fn rejects_non_contiguous_exhaustion_without_partial_allocation() {
        let mut bytes = image(4, 4);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.allocate_extent(5), Err(Sysfs2Error::NoContiguousExtent));
        assert_eq!(fs.allocate_extent(4), Ok((0, 4)));
    }


    #[test]
    fn writes_zero_fill_sparse_gaps_and_truncate_clears_exposed_bytes() {
        let mut bytes = image(8, 4);
        {
            let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
            assert_eq!(fs.allocate_extent(1), Ok((0, 1)));
            let index = fs.allocate_inode().unwrap();
            let record = fs.inode_record_offset(index).unwrap();
            put_u16(fs.image, record, 0).unwrap();
            put_u32(fs.image, record + 6, 0).unwrap();
            put_u32(fs.image, record + 10, 1).unwrap();
            fs.image[record + 14..record + 18].copy_from_slice(b"data");
            assert_eq!(fs.write_file_at(index, 4, b"X"), Ok(1));
            let inode = fs.inode(index).unwrap();
            let mut content = [0xFF; 5];
            assert_eq!(fs.read_file_at(&inode, 0, &mut content), Ok(5));
            assert_eq!(content, [0, 0, 0, 0, b'X']);
            fs.truncate_file(index, 1).unwrap();
            fs.truncate_file(index, 5).unwrap();
            let inode = fs.inode(index).unwrap();
            let mut content = [0xFF; 5];
            assert_eq!(fs.read_file_at(&inode, 0, &mut content), Ok(5));
            assert_eq!(content, [0, 0, 0, 0, 0]);
        }
    }
    fn filesystem_with_directory_capacity() -> (Vec<u8>, u32) {
        let mut bytes = image(8, 8);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let (first, count) = fs.allocate_extent(1).unwrap();
        let root_record = fs.inode_record_offset(0).unwrap();
        put_u32(fs.image, root_record + 6, first).unwrap();
        put_u32(fs.image, root_record + 10, count).unwrap();
        drop(fs);
        (bytes, first)
    }

    #[test]
    fn creates_files_and_directories_and_publishes_directory_entries() {
        let (mut bytes, directory_block) = filesystem_with_directory_capacity();
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let file = fs.create_file(0, "notes.txt").unwrap();
        let dir = fs.create_dir(0, "docs").unwrap();
        assert_eq!(file, 1);
        assert_eq!(dir, 2);
        assert_eq!(fs.inode(file).unwrap().name_str(), Some("notes.txt"));
        assert!(!fs.inode(file).unwrap().is_directory());
        assert!(fs.inode(dir).unwrap().is_directory());
        let entries = fs.data_offset(directory_block).unwrap();
        assert_eq!(get_u32(fs.image, entries), Some(file));
        assert_eq!(get_u32(fs.image, entries + 4), Some(dir));
        assert_eq!(fs.inode(0).unwrap().size, 8);
    }

    #[test]
    fn creates_file_with_data_and_resolves_it_by_name() {
        let (mut bytes, _) = filesystem_with_directory_capacity();
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let file = fs.create_file_with_data(0, "persist.txt", b"SYSFS2 durable payload").unwrap();
        assert_eq!(fs.lookup_child(0, "persist.txt"), Ok(file));
        let inode = fs.inode(file).unwrap();
        assert_eq!(inode.size, b"SYSFS2 durable payload".len() as u32);
        let mut content = [0u8; 22];
        assert_eq!(fs.read_file_at(&inode, 0, &mut content), Ok(content.len()));
        assert_eq!(&content, b"SYSFS2 durable payload");
        assert_eq!(SimpleFs2Mut::parse(&mut bytes).unwrap().lookup_child(0, "persist.txt"), Ok(file));
    }

    #[test]
    fn create_file_with_data_rolls_back_when_extent_is_unavailable() {
        let mut bytes = image(8, 1);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let before = fs.image.to_vec();
        assert_eq!(fs.create_file_with_data(0, "too-large.bin", &[0xA5; 513]),
            Err(Sysfs2Error::NoContiguousExtent));
        assert_eq!(fs.image, before.as_slice());
        assert_eq!(fs.lookup_child(0, "too-large.bin"), Err(Sysfs2Error::NotFound));
        assert_eq!(fs.inode(1), Err(Sysfs2Error::NotFound));
    }

    #[test]
    fn rejects_duplicate_or_invalid_names_without_publishing_an_inode() {
        let (mut bytes, _) = filesystem_with_directory_capacity();
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.create_file(0, "same"), Ok(1));
        assert_eq!(fs.create_file(0, "same"), Err(Sysfs2Error::AlreadyExists));
        assert_eq!(fs.create_file(0, "../escape"), Err(Sysfs2Error::InvalidName));
        assert_eq!(fs.create_file(0, ""), Err(Sysfs2Error::InvalidName));
        assert_eq!(fs.inode(2), Err(Sysfs2Error::NotFound));
        assert_eq!(fs.inode(0).unwrap().size, 4);
    }

    #[test]
    fn removes_files_and_reuses_inode_and_extent_without_double_free() {
        let (mut bytes, _) = filesystem_with_directory_capacity();
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let file = fs.create_file(0, "temporary").unwrap();
        let (block, count) = fs.allocate_extent(2).unwrap();
        let record = fs.inode_record_offset(file).unwrap();
        put_u32(fs.image, record + 6, block).unwrap();
        put_u32(fs.image, record + 10, count).unwrap();
        fs.remove_file(0, "temporary").unwrap();
        assert_eq!(fs.inode(file), Err(Sysfs2Error::NotFound));
        assert_eq!(fs.allocate_inode(), Ok(file));
        assert_eq!(fs.allocate_extent(2), Ok((block, count)));
        assert_eq!(fs.free_extent(block, count), Ok(()));
        assert_eq!(fs.free_extent(block, count), Err(Sysfs2Error::InvalidExtent));
    }

    #[test]
    fn protects_root_and_non_empty_directories_from_removal() {
        let (mut bytes, _) = filesystem_with_directory_capacity();
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.remove_empty_dir(0, "root"), Err(Sysfs2Error::NotFound));
        let dir = fs.create_dir(0, "folder").unwrap();
        fs.create_file(dir, "inside").unwrap();
        assert_eq!(fs.remove_empty_dir(0, "folder"), Err(Sysfs2Error::DirectoryNotEmpty));
        assert!(fs.inode(dir).is_ok());
    }

    #[test]
    fn grows_directory_extent_and_preserves_existing_entries() {
        let mut bytes = image(140, 4);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        for index in 0..129 {
            let name = std::format!("f{index}");
            fs.create_file(0, &name).unwrap();
        }
        let root = fs.inode(0).unwrap();
        assert_eq!(root.size, 129 * 4);
        assert_eq!(root.block_count, 2);
        let mut found = false;
        let start = fs.data_offset(root.first_block).unwrap();
        for slot in 0..root.size / 4 {
            let child = get_u32(fs.image, start + slot as usize * 4).unwrap();
            if fs.inode(child).unwrap().name_str() == Some("f0") { found = true; }
        }
        assert!(found);
    }

    #[test]
    fn free_extent_rejects_live_inode_references_and_double_free() {
        let mut bytes = image(8, 8);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let (first, count) = fs.allocate_extent(2).unwrap();
        let inode = fs.allocate_inode().unwrap();
        let record = fs.inode_record_offset(inode).unwrap();
        put_u32(fs.image, record + 6, first).unwrap();
        put_u32(fs.image, record + 10, count).unwrap();
        assert_eq!(fs.free_extent(first, count), Err(Sysfs2Error::InodeReferenced));
        // free_inode owns reclamation of both the inode and its extent.
        assert_eq!(fs.free_inode(inode), Ok(()));
        assert_eq!(fs.free_extent(first, count), Err(Sysfs2Error::InvalidExtent));
    }

    #[test]
    fn directory_growth_failure_does_not_allocate_an_inode() {
        let mut bytes = image(4, 4);
        let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        assert_eq!(fs.allocate_extent(4), Ok((0, 4)));
        assert_eq!(fs.create_file(0, "blocked"), Err(Sysfs2Error::NoContiguousExtent));
        assert_eq!(fs.inode(1), Err(Sysfs2Error::NotFound));
        assert_eq!(fs.inode(0).unwrap().size, 0);
    }

    #[test]
    fn truncate_to_zero_reclaims_extent_and_handles_repeated_and_empty_files() {
        // Only 3 data blocks total: 1 for root directory + 2 for file data.
        // Without extent reclamation, repeated write + truncate(0) cycles on
        // distinct files exhaust the volume.
        let mut bytes = image(8, 3);
        let (first_file, second_file) = {
            let mut fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
            let first = fs.create_file(0, "a").unwrap();
            // Truncating an already-empty file must be a safe no-op.
            assert_eq!(fs.truncate_file(first, 0), Ok(()));
            let empty = fs.inode(first).unwrap();
            assert_eq!((empty.size, empty.first_block, empty.block_count), (0, 0, 0));

            // Write across 2 blocks (fills the entire remaining data region).
            let payload = [0xAB; 600];
            assert_eq!(fs.write_file_at_growing(first, 0, &payload), Ok(payload.len()));
            let full = fs.inode(first).unwrap();
            assert_eq!(full.size, 600);
            assert_eq!(full.block_count, 2);
            let old_first_block = full.first_block;

            // Partial non-zero truncate keeps the extent intact and shrinks size.
            assert_eq!(fs.truncate_file(first, 10), Ok(()));
            let partial = fs.inode(first).unwrap();
            assert_eq!((partial.size, partial.first_block, partial.block_count), (10, old_first_block, 2));

            // Truncating to zero must clear size/first_block/block_count and free bitmap bits.
            assert_eq!(fs.truncate_file(first, 0), Ok(()));
            let zeroed = fs.inode(first).unwrap();
            assert_eq!((zeroed.size, zeroed.first_block, zeroed.block_count), (0, 0, 0));
            for block in old_first_block..old_first_block + 2 {
                assert_eq!(fs.bit_is_set(false, block), Ok(false));
            }
            // Repeating truncate(0) must be idempotent without double-free errors.
            assert_eq!(fs.truncate_file(first, 0), Ok(()));

            // Reclaimed blocks must be reusable by another file immediately.
            let second = fs.create_file(0, "b").unwrap();
            assert_eq!(fs.write_file_at_growing(second, 0, &payload), Ok(payload.len()));
            let second_inode = fs.inode(second).unwrap();
            assert_eq!((second_inode.size, second_inode.first_block, second_inode.block_count), (600, old_first_block, 2));

            // Truncating the already-empty first file again must not disturb the
            // blocks now owned by the second file.
            assert_eq!(fs.truncate_file(first, 0), Ok(()));
            for block in old_first_block..old_first_block + 2 {
                assert_eq!(fs.bit_is_set(false, block), Ok(true));
            }
            assert_eq!(fs.truncate_file(second, 0), Ok(()));
            (first, second)
        };

        // Full reparsing must confirm bitmap, inode and directory invariants.
        let fs = SimpleFs2Mut::parse(&mut bytes).unwrap();
        let a = fs.inode(first_file).unwrap();
        let b = fs.inode(second_file).unwrap();
        assert_eq!((a.size, a.first_block, a.block_count), (0, 0, 0));
        assert_eq!((b.size, b.first_block, b.block_count), (0, 0, 0));
    }

}
