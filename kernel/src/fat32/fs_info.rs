//! FSInfo sector handling for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::Fat32Error;
use crate::fat32::Fat32Fs;
use alloc::vec;

/// FSInfo sector structure (512 bytes)
#[derive(Clone, Copy, Debug)]
#[repr(C, packed)]
pub struct FsInfo {
    pub lead_sig: u32,        // 0x41615252
    pub reserved1: [u8; 480], // Reserved
    pub struc_sig: u32,       // 0x61417272
    pub free_count: u32,      // Last known free cluster count (0xFFFFFFFF = unknown)
    pub nxt_free: u32,        // Next free cluster hint (0xFFFFFFFF = unknown)
    pub reserved2: [u8; 12],  // Reserved
    pub trail_sig: u32,       // 0xAA550000
}

impl FsInfo {
    pub const SIZE: usize = 512;
    pub const LEAD_SIG: u32 = 0x41615252;
    pub const STRUC_SIG: u32 = 0x61417272;
    pub const TRAIL_SIG: u32 = 0xAA550000;
}

/// Read and validate FSInfo sector
pub fn read_fsinfo<D: SectorDevice>(
    device: &mut D,
    lba: u64,
) -> Result<FsInfo, Fat32Error> {
    let mut sector = [0u8; SECTOR_SIZE];
    device.read_sector(lba, &mut sector).map_err(Fat32Error::Block)?;
    
    let mut fsinfo = FsInfo {
        lead_sig: u32::from_le_bytes([sector[0], sector[1], sector[2], sector[3]]),
        reserved1: [0u8; 480],
        struc_sig: u32::from_le_bytes([sector[484], sector[485], sector[486], sector[487]]),
        free_count: u32::from_le_bytes([sector[488], sector[489], sector[490], sector[491]]),
        nxt_free: u32::from_le_bytes([sector[492], sector[493], sector[494], sector[495]]),
        reserved2: [0u8; 12],
        trail_sig: u32::from_le_bytes([sector[508], sector[509], sector[510], sector[511]]),
    };
    
    // Copy reserved1
    fsinfo.reserved1.copy_from_slice(&sector[4..484]);
    fsinfo.reserved2.copy_from_slice(&sector[496..508]);
    
    Ok(fsinfo)
}

/// Check if FSInfo is valid (signatures match)
pub fn is_fsinfo_valid(fsinfo: &FsInfo) -> bool {
    fsinfo.lead_sig == FsInfo::LEAD_SIG
        && fsinfo.struc_sig == FsInfo::STRUC_SIG
        && fsinfo.trail_sig == FsInfo::TRAIL_SIG
}

/// Invalidate FSInfo (set Free_Count and Nxt_Free to 0xFFFFFFFF) before any mutation
/// This is called before the first FAT mutation in a session
pub fn invalidate_fsinfo_if_valid<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
) -> Result<(), Fat32Error> {
    if let Some(fsinfo_lba) = fs.fs_info_lba {
        // Read and validate FSInfo
        let mut sector = [0u8; SECTOR_SIZE];
        fs.device.read_sector(fsinfo_lba, &mut sector).map_err(Fat32Error::Block)?;
        
        let mut fsinfo = FsInfo {
            lead_sig: u32::from_le_bytes([sector[0], sector[1], sector[2], sector[3]]),
            reserved1: [0u8; 480],
            struc_sig: u32::from_le_bytes([sector[484], sector[485], sector[486], sector[487]]),
            free_count: u32::from_le_bytes([sector[488], sector[489], sector[490], sector[491]]),
            nxt_free: u32::from_le_bytes([sector[492], sector[493], sector[494], sector[495]]),
            reserved2: [0u8; 12],
            trail_sig: u32::from_le_bytes([sector[508], sector[509], sector[510], sector[511]]),
        };
        
        fsinfo.reserved1.copy_from_slice(&sector[4..484]);
        fsinfo.reserved2.copy_from_slice(&sector[496..508]);
        
        if is_fsinfo_valid(&fsinfo) {
            // Invalidate: set to 0xFFFFFFFF
            sector[488..492].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
            sector[492..496].copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
            
            fs.device.write_sector(fsinfo_lba, &sector).map_err(Fat32Error::Block)?;
            fs.device.flush().map_err(Fat32Error::Block)?;
        }
    }
    Ok(())
}

/// Read FSInfo for inspection (does not modify)
pub fn read_fsinfo_for_inspection<D: SectorDevice>(
    fs: &Fat32Fs<D>,
) -> Result<Option<FsInfo>, Fat32Error> {
    if let Some(fsinfo_lba) = fs.fs_info_lba {
        let mut sector = [0u8; SECTOR_SIZE];
        // We need mutable access to device for read, but fs is immutable here
        // This would need a different approach in practice
        // For now, return None
        Ok(None)
    } else {
        Ok(None)
    }
}

/// Try to use FSInfo Nxt_Free as allocation hint
pub fn fsinfo_allocation_hint<D: SectorDevice>(
    fs: &Fat32Fs<D>,
) -> Option<u32> {
    // This would read FSInfo and return nxt_free if valid
    // For now, return None (caller will use root_clus as hint)
    None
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
    
    #[test]
    fn test_fsinfo_validation() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0..4].copy_from_slice(&FsInfo::LEAD_SIG.to_le_bytes());
        sector[484..488].copy_from_slice(&FsInfo::STRUC_SIG.to_le_bytes());
        sector[508..512].copy_from_slice(&FsInfo::TRAIL_SIG.to_le_bytes());
        disk.write_sector(1, &sector).unwrap();
        
        let fsinfo = read_fsinfo(&mut disk, 1).unwrap();
        assert!(is_fsinfo_valid(&fsinfo));
        // Packed struct fields cannot be referenced directly; compare copies.
        let lead = fsinfo.lead_sig;
        let struc = fsinfo.struc_sig;
        let trail = fsinfo.trail_sig;
        assert_eq!(lead, FsInfo::LEAD_SIG);
        assert_eq!(struc, FsInfo::STRUC_SIG);
        assert_eq!(trail, FsInfo::TRAIL_SIG);
    }
    
    #[test]
    fn test_invalid_fsinfo() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        // Invalid lead signature
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0..4].copy_from_slice(&0x00000000u32.to_le_bytes());
        sector[484..488].copy_from_slice(&FsInfo::STRUC_SIG.to_le_bytes());
        sector[508..512].copy_from_slice(&FsInfo::TRAIL_SIG.to_le_bytes());
        disk.write_sector(1, &sector).unwrap();
        
        let fsinfo = read_fsinfo(&mut disk, 1).unwrap();
        assert!(!is_fsinfo_valid(&fsinfo));
    }
}