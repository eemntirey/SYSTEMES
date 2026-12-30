//! FAT32 filesystem implementation for SYSTEMES OS.
//!
//! This module implements a read/write FAT32 filesystem according to
//! WP2.2-A specification (Revision 8).
//!
//! Key features:
//! - BPB parsing and validation (§2.1)
//! - FAT table operations with two-copy ordering (§5.4)
//! - Directory operations with 8.3 and LFN support (§4)
//! - File operations with proper write ordering (§5.3)
//! - Cluster allocation with zero-fill before FAT marking (§5.2)
//! - Volume clean/unclean state via ClnShutBit (§5.5)
//! - FSInfo advisory invalidation (§5.6)

pub mod bpb;
pub mod fs_info;
pub mod fat;
pub mod cluster;
pub mod dir;
pub mod lfn;
pub mod file;
pub mod root;

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::vfs::VfsError;
use alloc::vec::Vec;
use alloc::vec;

/// FAT32 mount options
#[derive(Clone, Copy, Debug, Default)]
pub struct Fat32MountOptions {
    /// Allow mounting unclean volume for writing
    pub allow_unclean: bool,
    /// Allow mounting volume with hard error for writing
    pub allow_hard_error: bool,
}

/// FAT32 mount state returned by mount_fat32
#[derive(Clone, Copy, Debug)]
pub struct Fat32MountState {
    /// Volume is marked unclean (ClnShutBit == 0)
    pub unclean: bool,
    /// Volume has hard error flag (HrdErrBit == 0)
    pub hard_error: bool,
    /// allow_unclean option was provided
    pub allow_unclean: bool,
    /// allow_hard_error option was provided
    pub allow_hard_error: bool,
    /// Volume is writable (both barriers lifted or not present)
    pub writable: bool,
    /// Reason if not writable
    pub read_only_reason: &'static str,
}

/// FAT32 filesystem handle
pub struct Fat32Fs<D: SectorDevice> {
    device: D,
    start_lba: u64,
    bpb: bpb::Bpb,
    fat_lba: u64,
    data_start_lba: u64,
    cluster_count: u32,
    cluster_size_bytes: u32,
    root_clus: u32,
    fs_info_lba: Option<u64>,
    bk_boot_sec_lba: u64,
    options: Fat32MountOptions,
    state: Fat32MountState,
    dirty: bool,
}

impl<D: SectorDevice> Fat32Fs<D> {
    /// Mount a FAT32 volume from a block device
    pub fn mount(mut device: D, start_lba: u64, options: Fat32MountOptions) -> Result<(Self, Fat32MountState), Fat32Error> {
        // Read and validate BPB
        let bpb = bpb::read_and_validate_bpb(&mut device, start_lba)?;
        
        let fat_lba = start_lba + bpb.rsvd_sec_cnt as u64;
        let data_start_lba = start_lba + bpb.rsvd_sec_cnt as u64 + (bpb.num_fats as u64 * bpb.fat_sz32 as u64);
        
        // Validate FAT[0] and FAT[1] entries 0 and 1
        fat::validate_fat_entries(&mut device, fat_lba, bpb.fat_sz32)?;
        
        // Read root directory cluster chain to verify it's readable
        let root_clus = bpb.root_clus;
        fat::verify_chain_readable(&mut device, fat_lba, bpb.fat_sz32, root_clus, bpb.cluster_count())?;
        
        // Determine FSInfo location
        let fs_info_lba = if bpb.fs_info > 0 {
            Some(start_lba + bpb.fs_info as u64)
        } else {
            None
        };
        
        let bk_boot_sec_lba = start_lba + bpb.bk_boot_sec as u64;
        
        // Read ClnShutBit and HrdErrBit from FAT[0] entry 1
        let (cln_shut_bit, hrd_err_bit) = fat::read_volume_flags(&mut device, fat_lba)?;
        
        let unclean = !cln_shut_bit;
        let hard_error = !hrd_err_bit;
        
        let mut writable = false;
        let mut read_only_reason = "";
        
        if unclean && !options.allow_unclean {
            read_only_reason = "volume unclean (ClnShutBit=0), use allow_unclean to enable writing";
        } else if hard_error && !options.allow_hard_error {
            read_only_reason = "volume has hard error (HrdErrBit=0), use allow_hard_error to enable writing";
        } else {
            writable = true;
            if unclean {
                read_only_reason = "volume unclean but allow_unclean enabled";
            } else if hard_error {
                read_only_reason = "volume has hard error but allow_hard_error enabled";
            } else {
                read_only_reason = "volume clean and writable";
            }
        }
        
        let state = Fat32MountState {
            unclean,
            hard_error,
            allow_unclean: options.allow_unclean,
            allow_hard_error: options.allow_hard_error,
            writable,
            read_only_reason,
        };
        
        let fs = Self {
            device,
            start_lba,
            bpb,
            fat_lba,
            data_start_lba,
            cluster_count: bpb.cluster_count(),
            cluster_size_bytes: bpb.cluster_size_bytes(),
            root_clus,
            fs_info_lba,
            bk_boot_sec_lba,
            options,
            state,
            dirty: false,
        };
        
        Ok((fs, state))
    }
    
    /// Get the BPB
    pub fn bpb(&self) -> &bpb::Bpb {
        &self.bpb
    }
    
    /// Get the mount state
    pub fn state(&self) -> Fat32MountState {
        self.state
    }
    
    /// Check if volume is writable
    pub fn is_writable(&self) -> bool {
        self.state.writable
    }
    
    /// Get the device for low-level operations
    pub fn device(&mut self) -> &mut D {
        &mut self.device
    }
    
    /// Get FAT LBA
    pub fn fat_lba(&self) -> u64 {
        self.fat_lba
    }
    
    /// Get data start LBA
    pub fn data_start_lba(&self) -> u64 {
        self.data_start_lba
    }
    
    /// Get cluster count
    pub fn cluster_count(&self) -> u32 {
        self.cluster_count
    }
    
    /// Get cluster size in bytes
    pub fn cluster_size_bytes(&self) -> u32 {
        self.cluster_size_bytes
    }
    
    /// Get root cluster
    pub fn root_clus(&self) -> u32 {
        self.root_clus
    }
    
    /// Get FSInfo LBA if available
    pub fn fs_info_lba(&self) -> Option<u64> {
        self.fs_info_lba
    }
    
    /// Get backup boot sector LBA
    pub fn bk_boot_sec_lba(&self) -> u64 {
        self.bk_boot_sec_lba
    }
    
    /// Mark volume as dirty (mutation occurred)
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }
    
    /// Check if volume is dirty
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    
    /// Mark volume clean on unmount (if all flushes succeeded)
    pub fn mark_clean(&mut self) -> Result<(), Fat32Error> {
        if self.dirty && self.state.writable {
            // Write ClnShutBit = 1: FAT#1 first, then FAT#0 (dedicated order for entry 1)
            fat::write_volume_flags(&mut self.device, self.fat_lba, true, self.bpb.media)?;
            self.dirty = false;
        }
        Ok(())
    }
}

/// FAT32 error types
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fat32Error {
    /// Invalid geometry (sector size, FAT size, etc.)
    InvalidGeometry,
    /// Invalid boot sector (signature, media, etc.)
    InvalidBootSector,
    /// Signature mismatch (0x55AA)
    SignatureMismatch,
    /// Unsupported geometry (FAT12/16, no FSInfo, no backup sector)
    UnsupportedGeometry,
    /// Volume too large for device
    VolumeTooLarge,
    /// Volume unclean and allow_unclean not set
    UncleanVolume,
    /// Corrupt FAT chain
    CorruptChain,
    /// Cluster out of range
    ClusterOutOfRange,
    /// No free clusters
    NoFreeClusters,
    /// Directory full (65536 entries limit)
    DirectoryFull,
    /// Invalid file name
    InvalidName,
    /// Name too long
    NameTooLong,
    /// File/directory not found
    NotFound,
    /// Already exists
    AlreadyExists,
    /// Not a directory
    NotADirectory,
    /// Is a directory
    IsDirectory,
    /// Directory not empty
    DirectoryNotEmpty,
    /// Read-only attribute set
    AccessDenied,
    /// Volume read-only (unclean or hard_error without options)
    ReadOnlyVolume,
    /// No space left on device
    NoSpace,
    /// Block device error
    Block(BlockDeviceError),
    /// I/O error
    Io,
    /// Durability not supported (flush failed)
    DurabilityUnsupported,
}

impl From<BlockDeviceError> for Fat32Error {
    fn from(e: BlockDeviceError) -> Self {
        Fat32Error::Block(e)
    }
}

impl From<Fat32Error> for VfsError {
    fn from(e: Fat32Error) -> Self {
        match e {
            Fat32Error::NotFound => VfsError::NotFound,
            Fat32Error::AlreadyExists => VfsError::AlreadyExists,
            Fat32Error::NotADirectory => VfsError::NotADirectory,
            Fat32Error::IsDirectory => VfsError::IsDirectory,
            Fat32Error::DirectoryNotEmpty => VfsError::DirectoryNotEmpty,
            Fat32Error::AccessDenied => VfsError::Busy, // Map to closest existing error
            Fat32Error::ReadOnlyVolume => VfsError::IoError, // No EROFS in current VFS
            Fat32Error::NoSpace => VfsError::IoError, // No ENOSPC in current VFS
            Fat32Error::NameTooLong => VfsError::NameTooLong,
            Fat32Error::InvalidName => VfsError::InvalidPath,
            Fat32Error::ClusterOutOfRange => VfsError::IoError,
            Fat32Error::CorruptChain => VfsError::IoError,
            Fat32Error::NoFreeClusters => VfsError::IoError,
            Fat32Error::DirectoryFull => VfsError::IoError,
            Fat32Error::Block(e) => match e {
                BlockDeviceError::OutOfRange => VfsError::IoError,
                BlockDeviceError::Io => VfsError::IoError,
                BlockDeviceError::FlushUnsupported => VfsError::IoError,
            },
            Fat32Error::Io => VfsError::IoError,
            Fat32Error::DurabilityUnsupported => VfsError::IoError,
            Fat32Error::UnsupportedGeometry => VfsError::NotMounted,
            Fat32Error::InvalidGeometry => VfsError::NotMounted,
            Fat32Error::InvalidBootSector => VfsError::NotMounted,
            Fat32Error::SignatureMismatch => VfsError::NotMounted,
            Fat32Error::VolumeTooLarge => VfsError::NotMounted,
            Fat32Error::UncleanVolume => VfsError::NotMounted,
        }
    }
}

/// Convert cluster number to LBA
pub fn cluster_to_lba(fs: &Fat32Fs<impl SectorDevice>, cluster: u32) -> Result<u64, Fat32Error> {
    if cluster < 2 || cluster > fs.cluster_count + 1 {
        return Err(Fat32Error::ClusterOutOfRange);
    }
    let offset = (cluster - 2) as u64 * fs.bpb.sec_per_clus as u64;
    Ok(fs.data_start_lba + offset)
}

/// Read a full cluster into a buffer
pub fn read_cluster<D: SectorDevice>(
    device: &mut D,
    fs: &Fat32Fs<D>,
    cluster: u32,
    buf: &mut [u8],
) -> Result<(), Fat32Error> {
    let lba = cluster_to_lba(fs, cluster)?;
    let sectors = fs.bpb.sec_per_clus as usize;
    for i in 0..sectors {
        let sector_lba = lba + i as u64;
        let sector_offset = i * SECTOR_SIZE;
        let end_offset = sector_offset + SECTOR_SIZE;
        device.read_sector(sector_lba, &mut buf[sector_offset..end_offset].try_into().map_err(|_| Fat32Error::Io)?)?;
    }
    Ok(())
}

/// Write a full cluster from a buffer
pub fn write_cluster<D: SectorDevice>(
    device: &mut D,
    fs: &Fat32Fs<D>,
    cluster: u32,
    buf: &[u8],
) -> Result<(), Fat32Error> {
    let lba = cluster_to_lba(fs, cluster)?;
    let sectors = fs.bpb.sec_per_clus as usize;
    for i in 0..sectors {
        let sector_lba = lba + i as u64;
        let sector_offset = i * SECTOR_SIZE;
        let end_offset = sector_offset + SECTOR_SIZE;
        device.write_sector(sector_lba, &buf[sector_offset..end_offset].try_into().map_err(|_| Fat32Error::Io)?)?;
    }
    Ok(())
}

/// Zero-fill a cluster
pub fn zero_cluster<D: SectorDevice>(
    device: &mut D,
    fs: &Fat32Fs<D>,
    cluster: u32,
) -> Result<(), Fat32Error> {
    let mut buf = vec![0u8; fs.cluster_size_bytes() as usize];
    write_cluster(device, fs, cluster, &buf)
}

/// Flush the device
pub fn flush_device<D: SectorDevice>(device: &mut D) -> Result<(), Fat32Error> {
    device.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    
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
    fn test_cluster_to_lba_bounds() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        // Write a minimal valid BPB
        setup_minimal_bpb(&mut disk);
        
        let (fs, _) = Fat32Fs::mount(disk, 0, Fat32MountOptions::default()).unwrap();
        
        // Valid cluster 2
        assert!(cluster_to_lba(&fs, 2).is_ok());
        // Valid cluster cluster_count + 1
        assert!(cluster_to_lba(&fs, fs.cluster_count + 1).is_ok());
        // Invalid cluster 0
        assert_eq!(cluster_to_lba(&fs, 0), Err(Fat32Error::ClusterOutOfRange));
        // Invalid cluster 1
        assert_eq!(cluster_to_lba(&fs, 1), Err(Fat32Error::ClusterOutOfRange));
        // Invalid cluster > cluster_count + 1
        assert_eq!(cluster_to_lba(&fs, fs.cluster_count + 2), Err(Fat32Error::ClusterOutOfRange));
    }
    
    fn setup_minimal_bpb(disk: &mut MemoryDisk) {
        // Write a minimal valid FAT32 BPB at sector 0
        let mut sector = [0u8; SECTOR_SIZE];
        
        // Jump boot (0xEB 0x3C 0x90)
        sector[0] = 0xEB;
        sector[1] = 0x3C;
        sector[2] = 0x90;
        
        // OEM name (8 bytes)
        sector[3..11].copy_from_slice(b"SYSTEMES");
        
        // BytsPerSec = 512
        sector[11..13].copy_from_slice(&512u16.to_le_bytes());
        
        // SecPerClus = 1
        sector[13] = 1;
        
        // RsvdSecCnt = 32 (enough for FSInfo and backup)
        sector[14..16].copy_from_slice(&32u16.to_le_bytes());
        
        // NumFATs = 2
        sector[16] = 2;
        
        // RootEntCnt = 0
        sector[17..19].copy_from_slice(&0u16.to_le_bytes());
        
        // TotSec16 = 0
        sector[19..21].copy_from_slice(&0u16.to_le_bytes());
        
        // Media = 0xF8
        sector[21] = 0xF8;
        
        // FATSz16 = 0
        sector[22..24].copy_from_slice(&0u16.to_le_bytes());
        
        // SecPerTrk = 32
        sector[24..26].copy_from_slice(&32u16.to_le_bytes());
        
        // NumHeads = 64
        sector[26..28].copy_from_slice(&64u16.to_le_bytes());
        
        // HiddSec = 0
        sector[28..32].copy_from_slice(&0u32.to_le_bytes());
        
        // TotSec32 = 1024
        sector[32..36].copy_from_slice(&1024u32.to_le_bytes());
        
        // FATSz32 = 4 (1 sector = 128 entries = 4 clusters max + 2)
        sector[36..40].copy_from_slice(&4u32.to_le_bytes());
        
        // ExtFlags = 0 (mirror enabled)
        sector[40..42].copy_from_slice(&0u16.to_le_bytes());
        
        // FSVer = 0
        sector[42..44].copy_from_slice(&0u16.to_le_bytes());
        
        // RootClus = 2
        sector[44..48].copy_from_slice(&2u32.to_le_bytes());
        
        // FSInfo = 1
        sector[48..50].copy_from_slice(&1u16.to_le_bytes());
        
        // BkBootSec = 6
        sector[50..52].copy_from_slice(&6u16.to_le_bytes());
        
        // Reserved
        sector[52..64].fill(0);
        
        // Drive number = 0x80
        sector[64] = 0x80;
        
        // Reserved
        sector[65] = 0;
        
        // Boot signature = 0x29
        sector[66] = 0x29;
        
        // Volume ID
        sector[67..71].copy_from_slice(&0x12345678u32.to_le_bytes());
        
        // Volume label (11 bytes)
        sector[71..82].copy_from_slice(b"NO NAME    ");
        
        // File system type (8 bytes)
        sector[82..90].copy_from_slice(b"FAT32   ");
        
        // Boot code (448 bytes) - leave zeros
        
        // Signature 0x55AA
        sector[510..512].copy_from_slice(&0xAA55u16.to_le_bytes());
        
        // Write BPB sector
        disk.write_sector(0, &sector).unwrap();
        
        // Write backup boot sector at sector 6
        disk.write_sector(6, &sector).unwrap();
        
        // Write FAT sectors (sectors 32-35 for FAT#0, 36-39 for FAT#1)
        let mut fat_sector = [0u8; SECTOR_SIZE];
        // FAT[0] = media in low byte
        fat_sector[0..4].copy_from_slice(&0x0FFFF8F0u32.to_le_bytes()); // FAT[0]
        fat_sector[4..8].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes()); // FAT[1] - ClnShutBit=1, HrdErrBit=1, EOC
        fat_sector[8..12].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes()); // FAT[2] - EOC (root cluster)
        fat_sector[12..16].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes()); // FAT[3] - EOC
        
        disk.write_sector(32, &fat_sector).unwrap(); // FAT#0
        disk.write_sector(36, &fat_sector).unwrap(); // FAT#1
        
        // Write root directory cluster (cluster 2 = LBA 40)
        let mut root_sector = [0u8; SECTOR_SIZE];
        // Empty directory (0x00 at start)
        root_sector[0] = 0x00;
        disk.write_sector(40, &root_sector).unwrap();
        
        // Write FSInfo at sector 1
        let mut fsinfo = [0u8; SECTOR_SIZE];
        fsinfo[0..4].copy_from_slice(&0x41615252u32.to_le_bytes()); // LeadSig
        fsinfo[484..488].copy_from_slice(&0x61417272u32.to_le_bytes()); // StrucSig
        fsinfo[508..512].copy_from_slice(&0xAA550000u32.to_le_bytes()); // TrailSig
        disk.write_sector(1, &fsinfo).unwrap();
    }
}