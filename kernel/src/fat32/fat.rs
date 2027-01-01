//! FAT table operations for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::Fat32Error;
use crate::fat32::flush_device;
use alloc::vec;

/// FAT entry values
pub const FAT_FREE: u32 = 0x00000000;
pub const FAT_BAD_CLUSTER: u32 = 0x0FFFFFF7;
pub const FAT_EOC_MIN: u32 = 0x0FFFFFF8;
pub const FAT_RESERVED_START: u32 = 0x0FFFFFF0;
pub const FAT_RESERVED_END: u32 = 0x0FFFFFF6;

/// Volume flags in FAT[1]
pub const CLN_SHUT_BIT: u32 = 1 << 27;  // Bit 27: 1 = clean shutdown
pub const HRD_ERR_BIT: u32 = 1 << 26;   // Bit 26: 1 = no hardware error

/// FAT entry mask (28 bits used)
pub const FAT_ENTRY_MASK: u32 = 0x0FFFFFFF;

/// Read a FAT entry from the specified FAT copy
pub fn read_fat_entry<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster: u32,
    copy: u8, // 0 for FAT#0, 1 for FAT#1
) -> Result<u32, Fat32Error> {
    if cluster >= fat_sz32 * 128 {
        return Err(Fat32Error::ClusterOutOfRange);
    }
    
    let entry_offset = cluster as u64 * 4;
    let sector_offset = entry_offset / SECTOR_SIZE as u64;
    let sector_index = (entry_offset % SECTOR_SIZE as u64) / 4;
    
    let lba = fat_lba + copy as u64 * fat_sz32 as u64 + sector_offset;
    
    let mut sector = [0u8; SECTOR_SIZE];
    device.read_sector(lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let entry = u32::from_le_bytes([
        sector[sector_index as usize * 4],
        sector[sector_index as usize * 4 + 1],
        sector[sector_index as usize * 4 + 2],
        sector[sector_index as usize * 4 + 3],
    ]);
    
    Ok(entry & FAT_ENTRY_MASK)
}

/// Write a FAT entry to the specified FAT copy
pub fn write_fat_entry<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster: u32,
    value: u32,
    copy: u8,
) -> Result<(), Fat32Error> {
    if cluster >= fat_sz32 * 128 {
        return Err(Fat32Error::ClusterOutOfRange);
    }
    
    let entry_offset = cluster as u64 * 4;
    let sector_offset = entry_offset / SECTOR_SIZE as u64;
    let sector_index = (entry_offset % SECTOR_SIZE as u64) / 4;
    
    let lba = fat_lba + copy as u64 * fat_sz32 as u64 + sector_offset;
    
    let mut sector = [0u8; SECTOR_SIZE];
    device.read_sector(lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let value = value & FAT_ENTRY_MASK;
    let bytes = value.to_le_bytes();
    let idx = sector_index as usize * 4;
    sector[idx] = bytes[0];
    sector[idx + 1] = bytes[1];
    sector[idx + 2] = bytes[2];
    sector[idx + 3] = bytes[3];
    
    device.write_sector(lba, &sector).map_err(Fat32Error::Block)?;
    Ok(())
}

/// Write a FAT entry to both copies with proper ordering
/// For ordinary entries: FAT#1 first, then FAT#0
/// For entry 1 (ClnShutBit): dedicated order (see write_volume_flags)
pub fn write_fat_entry_both<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster: u32,
    value: u32,
) -> Result<(), Fat32Error> {
    // Ordinary order: FAT#1 first, then FAT#0
    write_fat_entry(device, fat_lba, fat_sz32, cluster, value, 1)?;
    device.flush().map_err(Fat32Error::Block)?;
    write_fat_entry(device, fat_lba, fat_sz32, cluster, value, 0)?;
    device.flush().map_err(Fat32Error::Block)?;
    Ok(())
}

/// Read volume flags (ClnShutBit and HrdErrBit) from FAT[0] entry 1
pub fn read_volume_flags<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
) -> Result<(bool, bool), Fat32Error> {
    let entry = read_fat_entry(device, fat_lba, fat_sz32, 1, 0)?;
    let cln_shut = (entry & CLN_SHUT_BIT) != 0;
    let hrd_err = (entry & HRD_ERR_BIT) != 0;
    Ok((cln_shut, hrd_err))
}

/// Write volume flags (ClnShutBit) with dedicated ordering for entry 1
/// 
/// For marking dirty (ClnShutBit = 0): FAT#0 first, then FAT#1
/// For marking clean (ClnShutBit = 1): FAT#1 first, then FAT#0
/// 
/// HrdErrBit is always preserved.
pub fn write_volume_flags<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    clean: bool, // true = ClnShutBit = 1 (clean), false = ClnShutBit = 0 (dirty)
    media: u8,
) -> Result<(), Fat32Error> {
    // Read current entry 1 from FAT#0 to preserve HrdErrBit and reserved bits
    let current = read_fat_entry(device, fat_lba, fat_sz32, 1, 0)?;
    let reserved = current & 0xF0000000; // Bits 31-28 (reserved)
    let hrd_err = current & HRD_ERR_BIT; // Preserve HrdErrBit
    
    let cln_shut = if clean { CLN_SHUT_BIT } else { 0 };
    let new_value = reserved | hrd_err | cln_shut | (media as u32 & 0xFF);
    
    if clean {
        // Rétablissement propre: FAT#1 first, then FAT#0
        write_fat_entry(device, fat_lba, fat_sz32, 1, new_value, 1)?;
        device.flush().map_err(Fat32Error::Block)?;
        write_fat_entry(device, fat_lba, fat_sz32, 1, new_value, 0)?;
        device.flush().map_err(Fat32Error::Block)?;
    } else {
        // Marquage sale: FAT#0 first, then FAT#1
        write_fat_entry(device, fat_lba, fat_sz32, 1, new_value, 0)?;
        device.flush().map_err(Fat32Error::Block)?;
        write_fat_entry(device, fat_lba, fat_sz32, 1, new_value, 1)?;
        device.flush().map_err(Fat32Error::Block)?;
    }
    
    Ok(())
}

/// Validate FAT[0] and FAT[1] entries 0 and 1
pub fn validate_fat_entries<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
) -> Result<(), Fat32Error> {
    // Read FAT[0] entry 0
    let fat0_entry0 = read_fat_entry(device, fat_lba, fat_sz32, 0, 0)?;
    // Media should be in low byte
    if (fat0_entry0 & 0xFF) == 0 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Read FAT[1] entry 0
    let fat1_entry0 = read_fat_entry(device, fat_lba, fat_sz32, 0, 1)?;
    if fat0_entry0 != fat1_entry0 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Read FAT[0] entry 1
    let fat0_entry1 = read_fat_entry(device, fat_lba, fat_sz32, 1, 0)?;
    // Should have EOC in low bits (or valid chain end)
    if (fat0_entry1 & 0x0FFFFFFF) < FAT_EOC_MIN && (fat0_entry1 & 0x0FFFFFFF) != 0 {
        // Entry 1 should be EOC or have ClnShutBit/HrdErrBit
    }
    
    // Read FAT[1] entry 1
    let fat1_entry1 = read_fat_entry(device, fat_lba, fat_sz32, 1, 1)?;
    if fat0_entry1 != fat1_entry1 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    Ok(())
}

/// Check if a FAT entry value indicates end of chain
pub fn is_eoc(value: u32) -> bool {
    (value & FAT_ENTRY_MASK) >= FAT_EOC_MIN
}

/// Check if a FAT entry value indicates a bad cluster
pub fn is_bad_cluster(value: u32) -> bool {
    (value & FAT_ENTRY_MASK) == FAT_BAD_CLUSTER
}

/// Check if a FAT entry value is in the reserved range
pub fn is_reserved(value: u32) -> bool {
    let v = value & FAT_ENTRY_MASK;
    v >= FAT_RESERVED_START && v <= FAT_RESERVED_END
}

/// Check if a FAT entry value is free
pub fn is_free(value: u32) -> bool {
    (value & FAT_ENTRY_MASK) == FAT_FREE
}

/// Get next cluster in chain, or None if EOC/bad/free
pub fn get_next_cluster<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster: u32,
) -> Result<Option<u32>, Fat32Error> {
    let entry = read_fat_entry(device, fat_lba, fat_sz32, cluster, 0)?;
    let masked = entry & FAT_ENTRY_MASK;
    
    if masked == FAT_FREE {
        return Err(Fat32Error::CorruptChain);
    }
    if masked == FAT_BAD_CLUSTER {
        return Err(Fat32Error::CorruptChain);
    }
    if is_reserved(masked) {
        return Err(Fat32Error::CorruptChain);
    }
    if masked >= FAT_EOC_MIN {
        return Ok(None);
    }
    if masked < 2 || masked > fat_sz32 * 128 - 1 {
        return Err(Fat32Error::CorruptChain);
    }
    Ok(Some(masked))
}

/// Follow a cluster chain, calling a callback for each cluster
/// Bounded by cluster_count to prevent infinite loops
pub fn walk_chain<D: SectorDevice, F>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster_count: u32,
    start_cluster: u32,
    mut callback: F,
) -> Result<(), Fat32Error>
where
    F: FnMut(u32) -> Result<(), Fat32Error>,
{
    let mut cluster = start_cluster;
    let mut visited = 0;
    
    loop {
        if visited > cluster_count {
            return Err(Fat32Error::CorruptChain);
        }
        if cluster < 2 || cluster > cluster_count + 1 {
            return Err(Fat32Error::CorruptChain);
        }
        
        callback(cluster)?;
        
        let next = get_next_cluster(device, fat_lba, fat_sz32, cluster)?;
        match next {
            Some(next_cluster) => cluster = next_cluster,
            None => break,
        }
        visited += 1;
    }
    
    Ok(())
}

/// Count free clusters in FAT#0
pub fn count_free_clusters<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster_count: u32,
) -> Result<u32, Fat32Error> {
    let mut free = 0u32;
    let max_cluster = cluster_count + 1;
    
    for cluster in 2..=max_cluster {
        let entry = read_fat_entry(device, fat_lba, fat_sz32, cluster, 0)?;
        if (entry & FAT_ENTRY_MASK) == FAT_FREE {
            free += 1;
        }
    }
    
    Ok(free)
}

/// Find first free cluster starting from hint
pub fn find_free_cluster<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster_count: u32,
    hint: u32,
) -> Result<Option<u32>, Fat32Error> {
    let max_cluster = cluster_count + 1;
    
    // Search from hint to end
    for cluster in hint..=max_cluster {
        let entry = read_fat_entry(device, fat_lba, fat_sz32, cluster, 0)?;
        if (entry & FAT_ENTRY_MASK) == FAT_FREE {
            return Ok(Some(cluster));
        }
    }
    
    // Wrap around and search from 2 to hint
    for cluster in 2..hint {
        let entry = read_fat_entry(device, fat_lba, fat_sz32, cluster, 0)?;
        if (entry & FAT_ENTRY_MASK) == FAT_FREE {
            return Ok(Some(cluster));
        }
    }
    
    Ok(None)
}

/// Allocate a chain of clusters
/// Returns the first cluster of the allocated chain
pub fn allocate_chain<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster_count: u32,
    hint: &mut u32,
    num_clusters: u32,
) -> Result<u32, Fat32Error> {
    if num_clusters == 0 {
        return Err(Fat32Error::InvalidGeometry);
    }
    
    let mut first_cluster = None;
    let mut prev_cluster = None;
    let mut allocated = 0u32;
    
    // Find first free cluster
    let start = find_free_cluster(device, fat_lba, fat_sz32, cluster_count, *hint)?;
    let mut cluster = start.ok_or(Fat32Error::NoFreeClusters)?;
    
    loop {
        // Mark as EOC in both FATs
        write_fat_entry(device, fat_lba, fat_sz32, cluster, FAT_EOC_MIN, 1)?;
        device.flush().map_err(Fat32Error::Block)?;
        write_fat_entry(device, fat_lba, fat_sz32, cluster, FAT_EOC_MIN, 0)?;
        device.flush().map_err(Fat32Error::Block)?;
        
        if first_cluster.is_none() {
            first_cluster = Some(cluster);
        }
        
        if let Some(prev) = prev_cluster {
            // Link previous to current
            write_fat_entry(device, fat_lba, fat_sz32, prev, cluster, 1)?;
            device.flush().map_err(Fat32Error::Block)?;
            write_fat_entry(device, fat_lba, fat_sz32, prev, cluster, 0)?;
            device.flush().map_err(Fat32Error::Block)?;
        }
        
        prev_cluster = Some(cluster);
        allocated += 1;
        
        if allocated >= num_clusters {
            break;
        }
        
        // Find next free cluster
        let next = find_free_cluster(device, fat_lba, fat_sz32, cluster_count, cluster + 1)?;
        cluster = next.ok_or(Fat32Error::NoFreeClusters)?;
    }
    
    *hint = cluster + 1;
    Ok(first_cluster.unwrap())
}

/// Free a cluster chain
///
/// The chain is collected before any FAT entry is cleared: freeing a cluster
/// while walking would erase the next-cluster pointer needed to continue.
pub fn free_chain<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    start_cluster: u32,
    cluster_count: u32,
) -> Result<(), Fat32Error> {
    let mut chain = alloc::vec::Vec::new();
    let mut cluster = start_cluster;
    let mut visited = 0;
    loop {
        if visited > cluster_count {
            return Err(Fat32Error::CorruptChain);
        }
        if cluster < 2 || cluster > cluster_count + 1 {
            return Err(Fat32Error::CorruptChain);
        }
        chain.push(cluster);
        match get_next_cluster(device, fat_lba, fat_sz32, cluster)? {
            Some(next_cluster) => cluster = next_cluster,
            None => break,
        }
        visited += 1;
    }
    // Free in FAT#1 first, then FAT#0
    for cluster in chain {
        write_fat_entry(device, fat_lba, fat_sz32, cluster, FAT_FREE, 1)?;
        device.flush().map_err(Fat32Error::Block)?;
        write_fat_entry(device, fat_lba, fat_sz32, cluster, FAT_FREE, 0)?;
        device.flush().map_err(Fat32Error::Block)?;
    }
    Ok(())
}

/// Set EOC on a cluster (mark as end of chain)
pub fn set_eoc<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    cluster: u32,
) -> Result<(), Fat32Error> {
    write_fat_entry_both(device, fat_lba, fat_sz32, cluster, FAT_EOC_MIN)
}

/// Link two clusters (prev -> next)
pub fn link_clusters<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    prev_cluster: u32,
    next_cluster: u32,
) -> Result<(), Fat32Error> {
    write_fat_entry_both(device, fat_lba, fat_sz32, prev_cluster, next_cluster)
}

/// Verify a chain is readable (no corrupt entries)
pub fn verify_chain_readable<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    fat_sz32: u32,
    start_cluster: u32,
    cluster_count: u32,
) -> Result<(), Fat32Error> {
    walk_chain(device, fat_lba, fat_sz32, cluster_count, start_cluster, |_| Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    
    struct MemoryDisk {
        bytes: Vec<u8>,
    }
    
    impl SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 {
            (self.bytes.len() / SECTOR_SIZE) as u64
        }
        
        fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = lba as usize * SECTOR_SIZE;
            let end = start + SECTOR_SIZE;
            if end > self.bytes.len() {
                return Err(BlockDeviceError::OutOfRange);
            }
            sector.copy_from_slice(&self.bytes[start..end]);
            Ok(())
        }
        
        fn write_sector(&mut self, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = lba as usize * SECTOR_SIZE;
            let end = start + SECTOR_SIZE;
            if end > self.bytes.len() {
                return Err(BlockDeviceError::OutOfRange);
            }
            self.bytes[start..end].copy_from_slice(sector);
            Ok(())
        }
        
        fn flush(&mut self) -> Result<(), BlockDeviceError> {
            Ok(())
        }
    }
    
    fn create_test_fat() -> MemoryDisk {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        // Write FAT sectors (simplified): chain 2 -> 3 -> 4 (EOC).
        let mut fat_sector = [0u8; SECTOR_SIZE];
        fat_sector[0..4].copy_from_slice(&0x0FFFF8F0u32.to_le_bytes()); // FAT[0] - media
        fat_sector[4..8].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes()); // FAT[1] - clean, no error
        fat_sector[8..12].copy_from_slice(&0x00000003u32.to_le_bytes()); // FAT[2] -> 3
        fat_sector[12..16].copy_from_slice(&0x00000004u32.to_le_bytes()); // FAT[3] -> 4
        fat_sector[16..20].copy_from_slice(&0x0FFFFFF8u32.to_le_bytes()); // FAT[4] - EOC
        fat_sector[20..24].copy_from_slice(&0x00000000u32.to_le_bytes()); // FAT[5] - free
        
        // Write to both FAT copies at sectors 32 and 36
        disk.write_sector(32, &fat_sector).unwrap();
        disk.write_sector(36, &fat_sector).unwrap();
        
        disk
    }
    
    #[test]
    fn test_read_write_fat_entry() {
        let mut disk = create_test_fat();
        
        // Chain 2 -> 3 -> 4 (EOC).
        let entry = read_fat_entry(&mut disk, 32, 4, 2, 0).unwrap();
        assert_eq!(entry, 3);
        let entry = read_fat_entry(&mut disk, 32, 4, 3, 0).unwrap();
        assert_eq!(entry, 4);
        let entry = read_fat_entry(&mut disk, 32, 4, 4, 0).unwrap();
        assert_eq!(entry, 0x0FFFFFF8); // EOC
    }
    
    #[test]
    fn test_volume_flags() {
        let mut disk = create_test_fat();
        
        let (cln_shut, hrd_err) = read_volume_flags(&mut disk, 32, 4).unwrap();
        assert!(cln_shut); // Clean
        assert!(hrd_err);  // No hardware error
        
        // Mark dirty
        write_volume_flags(&mut disk, 32, 4, false, 0xF8).unwrap();
        let (cln_shut, hrd_err) = read_volume_flags(&mut disk, 32, 4).unwrap();
        assert!(!cln_shut);
        assert!(hrd_err); // Preserved
        
        // Mark clean
        write_volume_flags(&mut disk, 32, 4, true, 0xF8).unwrap();
        let (cln_shut, hrd_err) = read_volume_flags(&mut disk, 32, 4).unwrap();
        assert!(cln_shut);
        assert!(hrd_err);
    }
    
    #[test]
    fn test_walk_chain() {
        let mut disk = create_test_fat();
        
        let mut clusters = Vec::new();
        walk_chain(&mut disk, 32, 4, 10, 2, |c| {
            clusters.push(c);
            Ok(())
        }).unwrap();
        
        // Cluster 2 -> 3 -> 4 (EOC)
        assert_eq!(clusters, vec![2, 3, 4]);
    }
    
    #[test]
    fn test_chain_detection() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        // Create a loop: 2 -> 3 -> 2
        let mut fat_sector = [0u8; SECTOR_SIZE];
        fat_sector[0..4].copy_from_slice(&0x0FFFF8F0u32.to_le_bytes());
        fat_sector[4..8].copy_from_slice(&0x00000003u32.to_le_bytes()); // 1 -> 3
        fat_sector[8..12].copy_from_slice(&0x00000003u32.to_le_bytes()); // 2 -> 3
        fat_sector[12..16].copy_from_slice(&0x00000002u32.to_le_bytes()); // 3 -> 2 (loop!)
        disk.write_sector(32, &fat_sector).unwrap();
        disk.write_sector(36, &fat_sector).unwrap();
        
        let result = walk_chain(&mut disk, 32, 4, 10, 2, |_| Ok(()));
        assert_eq!(result, Err(Fat32Error::CorruptChain));
    }
    
    #[test]
    fn test_free_chain() {
        let mut disk = create_test_fat();
        
        free_chain(&mut disk, 32, 4, 2, 10).unwrap();
        
        // Verify clusters 2, 3, 4 are now free
        let entry2 = read_fat_entry(&mut disk, 32, 4, 2, 0).unwrap();
        let entry3 = read_fat_entry(&mut disk, 32, 4, 3, 0).unwrap();
        let entry4 = read_fat_entry(&mut disk, 32, 4, 4, 0).unwrap();
        
        assert_eq!(entry2 & FAT_ENTRY_MASK, FAT_FREE);
        assert_eq!(entry3 & FAT_ENTRY_MASK, FAT_FREE);
        assert_eq!(entry4 & FAT_ENTRY_MASK, FAT_FREE);
    }
}