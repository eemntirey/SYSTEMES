//! Cluster operations for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::Fat32Error;
use crate::fat32::Fat32Fs;
use alloc::vec::Vec;
use alloc::vec;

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
    fs: &mut Fat32Fs<D>,
    cluster: u32,
    buf: &mut [u8],
) -> Result<(), Fat32Error> {
    let lba = cluster_to_lba(fs, cluster)?;
    let sectors = fs.bpb.sec_per_clus as usize;
    if buf.len() != fs.cluster_size_bytes() as usize {
        return Err(Fat32Error::InvalidGeometry);
    }
    let device = &mut fs.device;
    for i in 0..sectors {
        let sector_lba = lba + i as u64;
        let sector_offset = i * SECTOR_SIZE;
        let end_offset = sector_offset + SECTOR_SIZE;
        // NOTE: copy through an explicit sector buffer. A bare
        // `&mut buf[a..b].try_into()` would parse as `&mut(buf[a..b].try_into())`
        // and hand the device a temporary copy instead of the caller's buffer.
        let mut sector = [0u8; SECTOR_SIZE];
        device.read_sector(sector_lba, &mut sector)?;
        buf[sector_offset..end_offset].copy_from_slice(&sector);
    }
    Ok(())
}

/// Write a full cluster from a buffer
pub fn write_cluster<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    cluster: u32,
    buf: &[u8],
) -> Result<(), Fat32Error> {
    let lba = cluster_to_lba(fs, cluster)?;
    let sectors = fs.bpb.sec_per_clus as usize;
    if buf.len() != fs.cluster_size_bytes() as usize {
        return Err(Fat32Error::InvalidGeometry);
    }
    let device = &mut fs.device;
    for i in 0..sectors {
        let sector_lba = lba + i as u64;
        let sector_offset = i * SECTOR_SIZE;
        let end_offset = sector_offset + SECTOR_SIZE;
        // NOTE: see read_cluster — never pass `&mut buf[a..b].try_into()`.
        let mut sector = [0u8; SECTOR_SIZE];
        sector.copy_from_slice(&buf[sector_offset..end_offset]);
        device.write_sector(sector_lba, &sector)?;
    }
    Ok(())
}

/// Zero-fill a cluster
pub fn zero_cluster<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    cluster: u32,
) -> Result<(), Fat32Error> {
    let size = fs.cluster_size_bytes() as usize;
    let mut buf = vec![0u8; size];
    write_cluster(fs, cluster, &buf)
}

/// Calculate number of clusters needed for a given byte size
pub fn clusters_needed(cluster_size: u32, bytes: u32) -> u32 {
    if bytes == 0 {
        return 0;
    }
    (bytes + cluster_size - 1) / cluster_size
}

/// Calculate cluster index and offset within cluster for a given byte offset
pub fn cluster_offset(cluster_size: u32, byte_offset: u32) -> (u32, u32) {
    let cluster_index = byte_offset / cluster_size;
    let offset_in_cluster = byte_offset % cluster_size;
    (cluster_index, offset_in_cluster)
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
    
    fn create_test_fs() -> Fat32Fs<MemoryDisk> {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0] = 0xEB; sector[1] = 0x3C; sector[2] = 0x90;
        sector[3..11].copy_from_slice(b"SYSTEMES");
        sector[11..13].copy_from_slice(&512u16.to_le_bytes());
        sector[13] = 1;
        sector[14..16].copy_from_slice(&32u16.to_le_bytes());
        sector[16] = 2;
        sector[17..19].copy_from_slice(&0u16.to_le_bytes());
        sector[19..21].copy_from_slice(&0u16.to_le_bytes());
        sector[21] = 0xF8;
        sector[22..24].copy_from_slice(&0u16.to_le_bytes());
        sector[24..26].copy_from_slice(&32u16.to_le_bytes());
        sector[26..28].copy_from_slice(&64u16.to_le_bytes());
        sector[28..32].copy_from_slice(&0u32.to_le_bytes());
        // 550 sectors keep the FAT capacity (4 * 128 entries) above the cluster count.
        sector[32..36].copy_from_slice(&550u32.to_le_bytes());
        sector[36..40].copy_from_slice(&4u32.to_le_bytes());
        sector[40..42].copy_from_slice(&0u16.to_le_bytes());
        sector[42..44].copy_from_slice(&0u16.to_le_bytes());
        sector[44..48].copy_from_slice(&2u32.to_le_bytes());
        sector[48..50].copy_from_slice(&1u16.to_le_bytes());
        sector[50..52].copy_from_slice(&6u16.to_le_bytes());
        sector[52..64].fill(0);
        sector[64] = 0x80;
        sector[65] = 0;
        sector[66] = 0x29;
        sector[67..71].copy_from_slice(&0x12345678u32.to_le_bytes());
        sector[71..82].copy_from_slice(b"NO NAME    ");
        sector[82..90].copy_from_slice(b"FAT32   ");
        sector[510..512].copy_from_slice(&0xAA55u16.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();
        disk.write_sector(6, &sector).unwrap();
        
        let mut fat_sector = [0u8; SECTOR_SIZE];
        fat_sector[0..4].copy_from_slice(&0x0FFFF8F0u32.to_le_bytes());
        fat_sector[4..8].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes());
        fat_sector[8..12].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes());
        fat_sector[12..16].copy_from_slice(&0x0FFFFFFFu32.to_le_bytes());
        disk.write_sector(32, &fat_sector).unwrap();
        disk.write_sector(36, &fat_sector).unwrap();
        
        let mut root_sector = [0u8; SECTOR_SIZE];
        root_sector[0] = 0x00;
        disk.write_sector(40, &root_sector).unwrap();
        
        let mut fsinfo = [0u8; SECTOR_SIZE];
        fsinfo[0..4].copy_from_slice(&0x41615252u32.to_le_bytes());
        fsinfo[484..488].copy_from_slice(&0x61417272u32.to_le_bytes());
        fsinfo[508..512].copy_from_slice(&0xAA550000u32.to_le_bytes());
        disk.write_sector(1, &fsinfo).unwrap();
        
        let options = crate::fat32::Fat32MountOptions::default();
        let (fs, _) = Fat32Fs::mount(disk, 0, options).unwrap();
        
        fs
    }
    
    #[test]
    fn test_cluster_to_lba() {
        let fs = create_test_fs();
        
        // Cluster 2 should be at data_start (LBA 40)
        assert_eq!(cluster_to_lba(&fs, 2).unwrap(), 40);
        assert_eq!(cluster_to_lba(&fs, 3).unwrap(), 41);
        assert_eq!(cluster_to_lba(&fs, 4).unwrap(), 42);
        
        // Invalid clusters
        assert_eq!(cluster_to_lba(&fs, 0), Err(Fat32Error::ClusterOutOfRange));
        assert_eq!(cluster_to_lba(&fs, 1), Err(Fat32Error::ClusterOutOfRange));
        assert_eq!(cluster_to_lba(&fs, fs.cluster_count + 2), Err(Fat32Error::ClusterOutOfRange));
    }
    
    #[test]
    fn test_read_write_cluster() {
        let mut fs = create_test_fs();
        
        let mut write_buf = vec![0xA5u8; fs.cluster_size_bytes() as usize];
        write_cluster(&mut fs, 2, &write_buf).unwrap();
        
        let mut read_buf = vec![0u8; fs.cluster_size_bytes() as usize];
        read_cluster(&mut fs, 2, &mut read_buf).unwrap();
        
        assert_eq!(read_buf, write_buf);
    }
    
    #[test]
    fn test_zero_cluster() {
        let mut fs = create_test_fs();
        
        // Write some data first
        let mut write_buf = vec![0xFFu8; fs.cluster_size_bytes() as usize];
        write_cluster(&mut fs, 2, &write_buf).unwrap();
        
        // Zero it
        zero_cluster(&mut fs, 2).unwrap();
        
        // Verify zeroed
        let mut read_buf = vec![0u8; fs.cluster_size_bytes() as usize];
        read_cluster(&mut fs, 2, &mut read_buf).unwrap();
        
        assert!(read_buf.iter().all(|&b| b == 0));
    }
    
    #[test]
    fn test_clusters_needed() {
        assert_eq!(clusters_needed(512, 0), 0);
        assert_eq!(clusters_needed(512, 1), 1);
        assert_eq!(clusters_needed(512, 512), 1);
        assert_eq!(clusters_needed(512, 513), 2);
        assert_eq!(clusters_needed(512, 1024), 2);
    }
    
    #[test]
    fn test_cluster_offset() {
        assert_eq!(cluster_offset(512, 0), (0, 0));
        assert_eq!(cluster_offset(512, 256), (0, 256));
        assert_eq!(cluster_offset(512, 512), (1, 0));
        assert_eq!(cluster_offset(512, 768), (1, 256));
        assert_eq!(cluster_offset(512, 1024), (2, 0));
    }
}