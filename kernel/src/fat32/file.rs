//! File operations for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::{Fat32Error, flush_device};
use crate::fat32::fat::{read_fat_entry, write_fat_entry_both, get_next_cluster, allocate_chain, free_chain, link_clusters, set_eoc};
use crate::fat32::dir::{DirEntry, read_dir_entry, write_dir_entry, create_dir_entry, write_dir_entries_to_buffer, find_free_slots, current_fat_timestamp, epoch_to_fat_time};
use crate::fat32::lfn::{validate_filename, assemble_lfn, utf16_to_utf8, is_lfn_entry};
use crate::fat32::cluster::{zero_cluster, read_cluster, write_cluster, cluster_to_lba};
use crate::fat32::fs_info::invalidate_fsinfo_if_valid;
use crate::fat32::Fat32Fs;
use alloc::vec::Vec;
use alloc::vec;
use alloc::string::String;
use alloc::format;

/// File handle for open files
#[derive(Clone, Copy, Debug)]
pub struct FatFileRef {
    /// LBA of the directory entry sector
    pub dir_entry_lba: u64,
    /// Slot offset within the directory (0-based, counting LFN + short as separate slots)
    pub slot_offset: u32,
    /// First cluster of the file
    pub first_cluster: u32,
    /// File size in bytes
    pub file_size: u32,
    /// Directory cluster containing this file
    pub parent_cluster: u32,
    /// Whether file is read-only
    pub read_only: bool,
    /// Whether file is a directory
    pub is_directory: bool,
}

/// Read a file at given offset
pub fn read_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &FatFileRef,
    offset: u32,
    buf: &mut [u8],
) -> Result<u32, Fat32Error> {
    if offset >= file.file_size {
        return Ok(0);
    }
    
    let to_read = core::cmp::min(buf.len() as u32, file.file_size - offset) as usize;
    let mut read = 0usize;
    
    // Find starting cluster
    let cluster_size = fs.cluster_size_bytes();
    let start_cluster_index = (offset / cluster_size) as u32;
    let mut cluster = file.first_cluster;
    
    // Walk to start cluster
    for _ in 0..start_cluster_index {
        let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        cluster = next.ok_or(Fat32Error::CorruptChain)?;
    }
    
    let mut cluster_offset = (offset % cluster_size) as usize;
    
    while read < to_read {
        let mut cluster_buf = vec![0u8; cluster_size as usize];
        read_cluster(fs, cluster, &mut cluster_buf)?;
        
        let available = cluster_size as usize - cluster_offset;
        let to_copy = core::cmp::min(available, to_read - read);
        
        buf[read..read + to_copy].copy_from_slice(&cluster_buf[cluster_offset..cluster_offset + to_copy]);
        read += to_copy;
        
        if read >= to_read {
            break;
        }
        
        cluster_offset = 0;
        let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        cluster = next.ok_or(Fat32Error::CorruptChain)?;
    }
    
    Ok(read as u32)
}

/// Write to a file at given offset (may extend file)
pub fn write_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &mut FatFileRef,
    offset: u32,
    data: &[u8],
) -> Result<u32, Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    if file.read_only {
        return Err(Fat32Error::AccessDenied);
    }
    
    // Check size limits
    let new_size = offset.checked_add(data.len() as u32).ok_or(Fat32Error::NoSpace)?;
    if new_size > u32::MAX {
        return Err(Fat32Error::NoSpace);
    }
    
    // Mark volume dirty if not already
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    // Invalidate FSInfo before any FAT mutation
    invalidate_fsinfo_if_valid(fs)?;
    
    // Ensure archive bit is set
    ensure_archive_bit(fs, file)?;
    
    let cluster_size = fs.cluster_size_bytes();
    let cluster_count = fs.cluster_count();
    let mut written = 0u32;
    let mut current_offset = offset;
    let mut remaining = data;
    
    // Find starting cluster
    let start_cluster_index = if offset > 0 { (offset / cluster_size) as u32 } else { 0 };
    let mut cluster = file.first_cluster;
    
    // If file is empty (first_cluster == 0), we'll need to allocate
    if cluster == 0 {
        // Allocate first cluster
        let mut hint = fs.bpb.root_clus; // Use root cluster as starting hint
        let first = allocate_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster_count, &mut hint, 1)?;
        cluster = first;
        file.first_cluster = cluster;
        
        // Zero-fill the new cluster
        zero_cluster(fs, cluster)?;
        flush_device(&mut fs.device)?;
    } else {
        // Walk to start cluster
        for _ in 0..start_cluster_index {
            let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
            cluster = next.ok_or(Fat32Error::CorruptChain)?;
        }
    }
    
    let mut cluster_offset = (offset % cluster_size) as usize;
    
    while !remaining.is_empty() {
        // Read cluster if we're not writing the whole cluster
        let mut cluster_buf = if cluster_offset > 0 || remaining.len() < cluster_size as usize {
            let mut buf = vec![0u8; cluster_size as usize];
            read_cluster(fs, cluster, &mut buf)?;
            buf
        } else {
            vec![0u8; cluster_size as usize]
        };
        
        let available = cluster_size as usize - cluster_offset;
        let to_write = core::cmp::min(available, remaining.len());
        
        cluster_buf[cluster_offset..cluster_offset + to_write].copy_from_slice(&remaining[..to_write]);
        write_cluster(fs, cluster, &cluster_buf)?;
        flush_device(&mut fs.device)?;
        
        written += to_write as u32;
        remaining = &remaining[to_write..];
        current_offset += to_write as u32;
        
        if remaining.is_empty() {
            break;
        }
        
        cluster_offset = 0;
        
        // Need next cluster
        let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        match next {
            Some(next_cluster) => cluster = next_cluster,
            None => {
                // Allocate new cluster
                let mut hint = cluster + 1;
                let new_cluster = allocate_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster_count, &mut hint, 1)?;
                link_clusters(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster, new_cluster)?;
                cluster = new_cluster;
            }
        }
    }
    
    // Update file size if extended
    if current_offset > file.file_size {
        file.file_size = current_offset;
        update_file_entry(fs, file)?;
    }
    
    Ok(written)
}

/// Truncate a file to a new size
pub fn truncate_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &mut FatFileRef,
    new_size: u32,
) -> Result<(), Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    if file.read_only {
        return Err(Fat32Error::AccessDenied);
    }
    
    if new_size == file.file_size {
        return Ok(());
    }
    
    if new_size > file.file_size {
        // Extension - delegate to write (which handles allocation)
        return Err(Fat32Error::InvalidGeometry); // Should not be called for extension
    }
    
    // Mark volume dirty
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    // Invalidate FSInfo
    invalidate_fsinfo_if_valid(fs)?;
    
    // Ensure archive bit
    ensure_archive_bit(fs, file)?;
    
    let cluster_size = fs.cluster_size_bytes();
    let cluster_count = fs.cluster_count();
    
    if new_size == 0 {
        // Truncate to zero: save old chain, update entry to FstClus=0, FileSize=0
        let old_first_cluster = file.first_cluster;
        
        // Update directory entry: FileSize=0 and FstClus=0 in same write
        file.file_size = 0;
        file.first_cluster = 0;
        update_file_entry(fs, file)?;
        
        // Free the old chain
        if old_first_cluster != 0 {
            free_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, old_first_cluster, cluster_count)?;
        }
    } else {
        // Calculate which clusters to keep and which to free
        let last_kept_cluster_index = (new_size - 1) / cluster_size;
        let mut cluster = file.first_cluster;
        
        for _ in 0..last_kept_cluster_index {
            let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
            cluster = next.ok_or(Fat32Error::CorruptChain)?;
        }
        
        // This is the last cluster to keep
        let last_kept = cluster;
        
        // Get the next cluster (first to free)
        let first_to_free = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        
        // Set EOC on last kept cluster
        set_eoc(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, last_kept)?;
        
        // Update file entry with new size
        file.file_size = new_size;
        update_file_entry(fs, file)?;
        
        // Free the rest of the chain
        if let Some(first_free) = first_to_free {
            free_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, first_free, cluster_count)?;
        }
    }
    
    Ok(())
}

/// Update a file's directory entry with current metadata
fn update_file_entry<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &FatFileRef,
) -> Result<(), Fat32Error> {
    let (time, date, _) = current_fat_timestamp();
    
    // Read the directory sector containing the entry
    let sector_lba = file.dir_entry_lba;
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    // Calculate slot within sector
    let slot_in_sector = (file.slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32) as usize;
    let entry_offset = slot_in_sector * DirEntry::SIZE;
    
    // Update the entry in the sector buffer
    let mut entry_data = [0u8; DirEntry::SIZE];
    entry_data.copy_from_slice(&sector[entry_offset..entry_offset + DirEntry::SIZE]);
    let mut entry = read_dir_entry(&entry_data);
    
    entry.file_size = file.file_size;
    entry.set_first_cluster(file.first_cluster);
    entry.wrt_time = time;
    entry.wrt_date = date;
    // Preserve archive bit
    entry.attr |= DirEntry::ATTR_ARCHIVE;
    
    write_dir_entry(&entry, &mut entry_data);
    sector[entry_offset..entry_offset + DirEntry::SIZE].copy_from_slice(&entry_data);
    
    // Write back and flush
    fs.device.write_sector(sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    Ok(())
}

/// Ensure archive bit is set on the file entry
fn ensure_archive_bit<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &FatFileRef,
) -> Result<(), Fat32Error> {
    let sector_lba = file.dir_entry_lba;
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let slot_in_sector = (file.slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32) as usize;
    let entry_offset = slot_in_sector * DirEntry::SIZE;
    
    let mut entry_data = [0u8; DirEntry::SIZE];
    entry_data.copy_from_slice(&sector[entry_offset..entry_offset + DirEntry::SIZE]);
    let mut entry = read_dir_entry(&entry_data);
    
    if entry.attr & DirEntry::ATTR_ARCHIVE == 0 {
        entry.attr |= DirEntry::ATTR_ARCHIVE;
        write_dir_entry(&entry, &mut entry_data);
        sector[entry_offset..entry_offset + DirEntry::SIZE].copy_from_slice(&entry_data);
        
        fs.device.write_sector(sector_lba, &sector).map_err(Fat32Error::Block)?;
        fs.device.flush().map_err(Fat32Error::Block)?;
    }
    
    Ok(())
}

/// Create a new file in the directory
pub fn create_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    parent_cluster: u32,
    name: &str,
) -> Result<FatFileRef, Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    
    validate_filename(name)?;
    
    // Mark volume dirty
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    invalidate_fsinfo_if_valid(fs)?;
    
    // Read existing directory entries to check for conflicts and generate short name
    let mut existing = Vec::new();
    read_directory(fs, parent_cluster, &mut existing)?;
    
    // Create directory entry (no clusters allocated yet for empty file)
    let (mut entry, lfn_entries) = create_dir_entry(name, DirEntry::ATTR_ARCHIVE, 0, 0, &existing)?;
    
    // Find free slots in parent directory
    let num_slots = lfn_entries.len() as u32 + 1;
    let (dir_cluster, slot_offset) = find_free_slots(fs, parent_cluster, num_slots)?;
    
    // Get the LBA of the directory sector containing the slot
    let entries_per_cluster = fs.cluster_size_bytes() / SECTOR_SIZE as u32 * (SECTOR_SIZE / DirEntry::SIZE) as u32;
    let sector_offset = (slot_offset / (SECTOR_SIZE / DirEntry::SIZE) as u32) as u32;
    let slot_in_sector = slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32;
    
    let dir_sector_lba = cluster_to_lba(fs, dir_cluster)? + sector_offset as u64;
    
    // Write entries to the directory
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(dir_sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let sector_slot_offset = slot_in_sector as u32;
    write_dir_entries_to_buffer(&mut sector, sector_slot_offset, &lfn_entries, &entry)?;
    
    // Write sector and flush
    fs.device.write_sector(dir_sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    // Calculate absolute slot offset
    let cluster_index = 0; // We don't track which cluster in the chain, assume first for now
    let absolute_slot = cluster_index * entries_per_cluster + slot_offset;
    
    Ok(FatFileRef {
        dir_entry_lba: dir_sector_lba,
        slot_offset: absolute_slot,
        first_cluster: 0,
        file_size: 0,
        parent_cluster,
        read_only: false,
        is_directory: false,
    })
}

/// Create a new directory
pub fn create_directory<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    parent_cluster: u32,
    name: &str,
) -> Result<FatFileRef, Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    
    validate_filename(name)?;
    
    // Mark volume dirty
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    invalidate_fsinfo_if_valid(fs)?;
    
    // Read existing entries
    let mut existing = Vec::new();
    read_directory(fs, parent_cluster, &mut existing)?;
    
    // Allocate cluster for new directory
    let cluster_count = fs.cluster_count();
    let mut hint = fs.bpb.root_clus;
    let dir_cluster = allocate_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster_count, &mut hint, 1)?;
    
    // Zero-fill the cluster
    zero_cluster(fs, dir_cluster)?;
    flush_device(&mut fs.device)?;
    
    // Initialize directory with "." and ".."
    let (time, date, tenths) = current_fat_timestamp();
    
    let mut dot_entry = DirEntry {
        name: *b".          ",
        attr: DirEntry::ATTR_DIRECTORY,
        nt_res: 0,
        crt_time_tenth: tenths,
        crt_time: time,
        crt_date: date,
        lst_acc_date: 0,
        fst_clus_hi: (dir_cluster >> 16) as u16,
        wrt_time: time,
        wrt_date: date,
        fst_clus_lo: (dir_cluster & 0xFFFF) as u16,
        file_size: 0,
    };
    
    let mut dotdot_entry = DirEntry {
        name: *b"..         ",
        attr: DirEntry::ATTR_DIRECTORY,
        nt_res: 0,
        crt_time_tenth: tenths,
        crt_time: time,
        crt_date: date,
        lst_acc_date: 0,
        fst_clus_hi: if parent_cluster == fs.root_clus { 0 } else { (parent_cluster >> 16) as u16 },
        wrt_time: time,
        wrt_date: time,
        fst_clus_lo: if parent_cluster == fs.root_clus { 0 } else { (parent_cluster & 0xFFFF) as u16 },
        file_size: 0,
    };
    
    // Write "." and ".." to the new directory cluster
    let mut dir_buf = vec![0u8; fs.cluster_size_bytes() as usize];
    write_dir_entry(&dot_entry, &mut dir_buf[0..DirEntry::SIZE]);
    write_dir_entry(&dotdot_entry, &mut dir_buf[DirEntry::SIZE..2 * DirEntry::SIZE]);
    
    write_cluster(fs, dir_cluster, &dir_buf)?;
    flush_device(&mut fs.device)?;
    
    // Create entry in parent directory
    let (entry, lfn_entries) = create_dir_entry(name, DirEntry::ATTR_DIRECTORY | DirEntry::ATTR_ARCHIVE, dir_cluster, 0, &existing)?;
    
    let num_slots = lfn_entries.len() as u32 + 1;
    let (_, slot_offset) = find_free_slots(fs, parent_cluster, num_slots)?;
    
    let entries_per_cluster = fs.cluster_size_bytes() / SECTOR_SIZE as u32 * (SECTOR_SIZE / DirEntry::SIZE) as u32;
    let sector_offset = (slot_offset / (SECTOR_SIZE / DirEntry::SIZE) as u32) as u32;
    let slot_in_sector = slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32;
    
    let dir_sector_lba = cluster_to_lba(fs, parent_cluster)? + sector_offset as u64;
    
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(dir_sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let sector_slot_offset = slot_in_sector as u32;
    write_dir_entries_to_buffer(&mut sector, sector_slot_offset, &lfn_entries, &entry)?;
    
    fs.device.write_sector(dir_sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    let cluster_index = 0;
    let absolute_slot = cluster_index * entries_per_cluster + slot_offset;
    
    Ok(FatFileRef {
        dir_entry_lba: dir_sector_lba,
        slot_offset: absolute_slot,
        first_cluster: dir_cluster,
        file_size: 0,
        parent_cluster,
        read_only: false,
        is_directory: true,
    })
}

/// Remove a file
pub fn remove_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &FatFileRef,
) -> Result<(), Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    if file.read_only {
        return Err(Fat32Error::AccessDenied);
    }
    if file.is_directory {
        return Err(Fat32Error::IsDirectory);
    }
    
    // Mark volume dirty
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    invalidate_fsinfo_if_valid(fs)?;
    
    // Mark short entry as deleted (0xE5)
    let sector_lba = file.dir_entry_lba;
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let slot_in_sector = (file.slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32) as usize;
    let entry_offset = slot_in_sector * DirEntry::SIZE;
    
    sector[entry_offset] = 0xE5;
    
    fs.device.write_sector(sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    // Mark LFN entries as deleted
    // Walk backwards from slot_offset - 1
    // This is simplified - in practice we need to walk the directory chain
    // For now, assume LFN entries are in the same sector before the short entry
    let mut lfn_offset = slot_in_sector;
    loop {
        if lfn_offset == 0 {
            // Need to read previous sector
            break;
        }
        lfn_offset -= 1;
        let check_offset = lfn_offset * DirEntry::SIZE;
        if sector[check_offset + 11] == DirEntry::ATTR_LFN {
            sector[check_offset] = 0xE5;
        } else {
            break;
        }
    }
    
    // Write back and flush
    fs.device.write_sector(sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    // Free the cluster chain
    if file.first_cluster != 0 {
        let cluster_count = fs.cluster_count();
        free_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, file.first_cluster, cluster_count)?;
    }
    
    Ok(())
}

/// Remove an empty directory
pub fn remove_directory<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    file: &FatFileRef,
) -> Result<(), Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    if file.read_only {
        return Err(Fat32Error::AccessDenied);
    }
    if !file.is_directory {
        return Err(Fat32Error::NotADirectory);
    }
    
    // Verify directory is empty (only "." and "..")
    let mut entries = Vec::new();
    read_directory(fs, file.first_cluster, &mut entries)?;
    
    if !entries.is_empty() {
        return Err(Fat32Error::DirectoryNotEmpty);
    }
    
    // Mark volume dirty
    if !fs.is_dirty() {
        crate::fat32::fat::write_volume_flags(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, false, fs.bpb.media)?;
        fs.mark_dirty();
    }
    
    invalidate_fsinfo_if_valid(fs)?;
    
    // Mark short entry as deleted
    let sector_lba = file.dir_entry_lba;
    let mut sector = [0u8; SECTOR_SIZE];
    fs.device.read_sector(sector_lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let slot_in_sector = (file.slot_offset % (SECTOR_SIZE / DirEntry::SIZE) as u32) as usize;
    let entry_offset = slot_in_sector * DirEntry::SIZE;
    
    sector[entry_offset] = 0xE5;
    
    fs.device.write_sector(sector_lba, &sector).map_err(Fat32Error::Block)?;
    fs.device.flush().map_err(Fat32Error::Block)?;
    
    // Mark LFN entries as deleted (same as file)
    // ... simplified
    
    // Free the entire directory cluster chain
    let cluster_count = fs.cluster_count();
    free_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, file.first_cluster, cluster_count)?;
    
    Ok(())
}

/// Read directory entries
pub fn read_directory<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    dir_cluster: u32,
    entries_out: &mut Vec<(String, DirEntry)>,
) -> Result<(), Fat32Error> {
    crate::fat32::dir::read_directory(fs, dir_cluster, entries_out)
}

/// Grow directory by allocating new cluster
pub fn grow_directory<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    dir_cluster: u32,
) -> Result<u32, Fat32Error> {
    if !fs.is_writable() {
        return Err(Fat32Error::ReadOnlyVolume);
    }
    
    // Find end of directory chain
    let mut last_cluster = dir_cluster;
    loop {
        let next = crate::fat32::fat::get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, last_cluster)?;
        match next {
            Some(next) => last_cluster = next,
            None => break,
        }
    }
    
    // Allocate new cluster
    let cluster_count = fs.cluster_count();
    let mut hint = last_cluster + 1;
    let new_cluster = allocate_chain(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster_count, &mut hint, 1)?;
    
    // Zero-fill
    zero_cluster(fs, new_cluster)?;
    flush_device(&mut fs.device)?;
    
    // Link to chain
    link_clusters(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, last_cluster, new_cluster)?;
    
        Ok(new_cluster)
}

/// Open a file by path, returning a FatFileRef
pub fn open_file<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    path: &str,
) -> Result<FatFileRef, Fat32Error> {
    if path == "/" {
        // Root directory
        return Ok(FatFileRef {
            dir_entry_lba: 0,
            slot_offset: 0,
            first_cluster: fs.root_clus(),
            file_size: 0,
            parent_cluster: 0,
            read_only: !fs.is_writable(),
            is_directory: true,
        });
    }
    
    let components: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let mut current_cluster = fs.root_clus();
    let mut parent_cluster = 0;
    
    for (i, component) in components.iter().enumerate() {
        crate::fat32::lfn::validate_filename(component).map_err(|_| Fat32Error::InvalidName)?;
        
        // Read directory entries
        let mut entries = Vec::new();
        crate::fat32::dir::read_directory(fs, current_cluster, &mut entries)?;
        
        let mut found = false;
        for (name, entry) in entries {
            if crate::fat32::lfn::names_equal_ci(&name, component) {
                found = true;
                let is_last = i == components.len() - 1;
                
                if entry.is_directory() {
                    if is_last {
                        return Ok(FatFileRef {
                            dir_entry_lba: 0, // Would need to track actual LBA
                            slot_offset: 0,
                            first_cluster: entry.first_cluster(),
                            file_size: 0,
                            parent_cluster: current_cluster,
                            read_only: !fs.is_writable() || entry.is_read_only(),
                            is_directory: true,
                        });
                    } else {
                        parent_cluster = current_cluster;
                        current_cluster = entry.first_cluster();
                    }
                } else {
                    if is_last {
                        return Ok(FatFileRef {
                            dir_entry_lba: 0,
                            slot_offset: 0,
                            first_cluster: entry.first_cluster(),
                            file_size: entry.file_size,
                            parent_cluster: current_cluster,
                            read_only: !fs.is_writable() || entry.is_read_only(),
                            is_directory: false,
                        });
                    } else {
                        return Err(Fat32Error::NotADirectory);
                    }
                }
                break;
            }
        }
        
        if !found {
            return Err(Fat32Error::NotFound);
        }
    }
    
    Err(Fat32Error::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    
    // Tests would require a full filesystem setup
    // Integration tests are in the main test suite
}