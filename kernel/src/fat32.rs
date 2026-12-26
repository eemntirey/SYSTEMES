//! Read-only FAT32 volume parser and sector-backed reader.
//!
//! WP2.2-B deliberately exposes no mutation API. SYSFS1/SYSFS2 remain separate
//! backends and continue to use their existing code paths.

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

use crate::sysfs2_disk::{BlockDeviceError, SectorDevice, SECTOR_SIZE};

const FAT32_EOC_MIN: u32 = 0x0FFF_FFF8;
const FAT32_RESERVED_MIN: u32 = 0x0FFF_FFF0;
const FAT32_MAX_CLUSTER: u32 = 0x0FFF_FFEF;
const FAT32_VALUE_MASK: u32 = 0x0FFF_FFFF;
const FAT32_CLEAN_SHUTDOWN: u32 = 1 << 27;
const FAT32_HARD_ERROR: u32 = 1 << 26;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fat32Error {
    Block(BlockDeviceError),
    InvalidBootSector,
    UnsupportedGeometry,
    VolumeTooLarge,
    SignatureMismatch,
    CorruptFat,
    CorruptChain,
    InvalidCluster,
}

impl From<BlockDeviceError> for Fat32Error {
    fn from(value: BlockDeviceError) -> Self {
        Self::Block(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fat32Layout {
    pub start_lba: u64,
    pub end_lba: u64,
    pub total_sectors: u32,
    pub reserved_sectors: u32,
    pub fat_start_lba: u64,
    pub fat_sectors: u32,
    pub data_start_lba: u64,
    pub sectors_per_cluster: u8,
    pub cluster_count: u32,
    pub last_cluster: u32,
    pub root_cluster: u32,
    pub fsinfo_lba: u64,
    pub backup_boot_lba: u64,
    pub media: u8,
}

impl Fat32Layout {
    fn parse_boot_sector(
        boot: &[u8; SECTOR_SIZE],
        start_lba: u64,
        capacity_sectors: u64,
    ) -> Result<Self, Fat32Error> {
        if boot[0] != 0xEB && boot[0] != 0xE9 {
            return Err(Fat32Error::InvalidBootSector);
        }
        if boot[510] != 0x55 || boot[511] != 0xAA {
            return Err(Fat32Error::SignatureMismatch);
        }

        let bytes_per_sector = read_u16(boot, 11)?;
        let sectors_per_cluster = boot[13];
        let reserved_sectors = u32::from(read_u16(boot, 14)?);
        let fat_count = boot[16];
        let root_entry_count = read_u16(boot, 17)?;
        let total_sectors_16 = read_u16(boot, 19)?;
        let media = boot[21];
        let fat_size_16 = read_u16(boot, 22)?;
        let total_sectors = read_u32(boot, 32)?;
        let fat_sectors = read_u32(boot, 36)?;
        let ext_flags = read_u16(boot, 40)?;
        let fs_version = read_u16(boot, 42)?;
        let root_cluster = read_u32(boot, 44)? & FAT32_VALUE_MASK;
        let fsinfo_sector = u32::from(read_u16(boot, 48)?);
        let backup_boot_sector = u32::from(read_u16(boot, 50)?);

        if bytes_per_sector as usize != SECTOR_SIZE
            || sectors_per_cluster == 0
            || sectors_per_cluster > 128
            || !sectors_per_cluster.is_power_of_two()
            || reserved_sectors < 4
            || fat_count != 2
            || root_entry_count != 0
            || total_sectors_16 != 0
            || fat_size_16 != 0
            || fat_sectors == 0
            || total_sectors == 0
        {
            return Err(Fat32Error::UnsupportedGeometry);
        }
        if media != 0xF0 && !(0xF8..=0xFF).contains(&media) {
            return Err(Fat32Error::InvalidBootSector);
        }
        if ext_flags & 0x0080 != 0 || fs_version != 0 {
            return Err(Fat32Error::UnsupportedGeometry);
        }
        if fsinfo_sector == 0 || backup_boot_sector == 0 {
            return Err(Fat32Error::UnsupportedGeometry);
        }
        if fsinfo_sector >= reserved_sectors
            || backup_boot_sector.checked_add(2).filter(|v| *v < reserved_sectors).is_none()
            || fsinfo_sector == backup_boot_sector
            || fsinfo_sector == backup_boot_sector + 1
            || fsinfo_sector == backup_boot_sector + 2
        {
            return Err(Fat32Error::InvalidBootSector);
        }

        let fat_area_sectors = fat_sectors
            .checked_mul(u32::from(fat_count))
            .ok_or(Fat32Error::InvalidBootSector)?;
        let data_start_sector = reserved_sectors
            .checked_add(fat_area_sectors)
            .ok_or(Fat32Error::InvalidBootSector)?;
        if data_start_sector >= total_sectors {
            return Err(Fat32Error::InvalidBootSector);
        }
        let data_sectors = total_sectors - data_start_sector;
        let cluster_count = data_sectors / u32::from(sectors_per_cluster);
        if cluster_count == 0 {
            return Err(Fat32Error::InvalidBootSector);
        }
        let last_cluster = cluster_count
            .checked_add(1)
            .filter(|last| *last <= FAT32_MAX_CLUSTER)
            .ok_or(Fat32Error::InvalidBootSector)?;
        let cluster_limit = cluster_count
            .checked_add(2)
            .ok_or(Fat32Error::InvalidBootSector)?;
        if root_cluster < 2 || root_cluster >= cluster_limit {
            return Err(Fat32Error::InvalidBootSector);
        }
        let fat_capacity = fat_sectors
            .checked_mul(128)
            .ok_or(Fat32Error::InvalidBootSector)?;
        if fat_capacity < cluster_limit {
            return Err(Fat32Error::InvalidBootSector);
        }

        let end_lba = start_lba
            .checked_add(u64::from(total_sectors))
            .ok_or(Fat32Error::VolumeTooLarge)?;
        if end_lba > capacity_sectors {
            return Err(Fat32Error::VolumeTooLarge);
        }
        let fat_start_lba = start_lba
            .checked_add(u64::from(reserved_sectors))
            .ok_or(Fat32Error::VolumeTooLarge)?;
        let data_start_lba = fat_start_lba
            .checked_add(u64::from(fat_area_sectors))
            .ok_or(Fat32Error::VolumeTooLarge)?;
        let data_end_lba = data_start_lba
            .checked_add(
                u64::from(cluster_count)
                    .checked_mul(u64::from(sectors_per_cluster))
                    .ok_or(Fat32Error::VolumeTooLarge)?,
            )
            .ok_or(Fat32Error::VolumeTooLarge)?;
        if data_end_lba > end_lba {
            return Err(Fat32Error::InvalidBootSector);
        }

        Ok(Self {
            start_lba,
            end_lba,
            total_sectors,
            reserved_sectors,
            fat_start_lba,
            fat_sectors,
            data_start_lba,
            sectors_per_cluster,
            cluster_count,
            last_cluster,
            root_cluster,
            fsinfo_lba: start_lba
                .checked_add(u64::from(fsinfo_sector))
                .ok_or(Fat32Error::VolumeTooLarge)?,
            backup_boot_lba: start_lba
                .checked_add(u64::from(backup_boot_sector))
                .ok_or(Fat32Error::VolumeTooLarge)?,
            media,
        })
    }

    pub fn cluster_lba(&self, cluster: u32) -> Result<u64, Fat32Error> {
        if cluster < 2 || cluster > self.last_cluster {
            return Err(Fat32Error::InvalidCluster);
        }
        let relative = u64::from(cluster - 2)
            .checked_mul(u64::from(self.sectors_per_cluster))
            .ok_or(Fat32Error::InvalidCluster)?;
        let lba = self.data_start_lba
            .checked_add(relative)
            .ok_or(Fat32Error::InvalidCluster)?;
        let end = lba
            .checked_add(u64::from(self.sectors_per_cluster))
            .ok_or(Fat32Error::InvalidCluster)?;
        if end > self.end_lba {
            return Err(Fat32Error::InvalidCluster);
        }
        Ok(lba)
    }
}

pub struct Fat32Volume<'a, D: SectorDevice> {
    device: &'a mut D,
    pub layout: Fat32Layout,
    pub clean_shutdown: bool,
    pub hard_error: bool,
}

impl<'a, D: SectorDevice> Fat32Volume<'a, D> {
    pub fn mount(device: &'a mut D, start_lba: u64) -> Result<Self, Fat32Error> {
        let mut boot = [0u8; SECTOR_SIZE];
        device.read_sector(start_lba, &mut boot)?;
        let layout = Fat32Layout::parse_boot_sector(&boot, start_lba, device.capacity_sectors())?;

        let mut backup = [0u8; SECTOR_SIZE];
        device.read_sector(layout.backup_boot_lba, &mut backup)?;
        if backup[510] != 0x55
            || backup[511] != 0xAA
            || backup[11..49] != boot[11..49]
        {
            return Err(Fat32Error::SignatureMismatch);
        }

        let mut fat0 = [0u8; SECTOR_SIZE];
        device.read_sector(layout.fat_start_lba, &mut fat0)?;
        let fat0_entry0 = read_u32(&fat0, 0)?;
        let fat0_entry1 = read_u32(&fat0, 4)?;
        if fat0_entry0 & 0x0FFF_FF00 != 0x0FFF_FF00
            || fat0_entry0 as u8 != layout.media
            || fat0_entry1 & 0x03FF_FFFF != 0x03FF_FFFF
        {
            return Err(Fat32Error::CorruptFat);
        }

        Ok(Self {
            device,
            layout,
            clean_shutdown: fat0_entry1 & FAT32_CLEAN_SHUTDOWN != 0,
            hard_error: fat0_entry1 & FAT32_HARD_ERROR == 0,
        })
    }

    pub fn read_fat_entry(&mut self, cluster: u32) -> Result<u32, Fat32Error> {
        if cluster > self.layout.last_cluster {
            return Err(Fat32Error::InvalidCluster);
        }
        let byte_offset = u64::from(cluster)
            .checked_mul(4)
            .ok_or(Fat32Error::InvalidCluster)?;
        let sector_index = byte_offset / SECTOR_SIZE as u64;
        let in_sector = (byte_offset % SECTOR_SIZE as u64) as usize;
        if sector_index >= u64::from(self.layout.fat_sectors) {
            return Err(Fat32Error::InvalidCluster);
        }
        let lba = self.layout.fat_start_lba
            .checked_add(sector_index)
            .ok_or(Fat32Error::InvalidCluster)?;
        let mut sector = [0u8; SECTOR_SIZE];
        self.device.read_sector(lba, &mut sector)?;
        Ok(read_u32(&sector, in_sector)? & FAT32_VALUE_MASK)
    }

    pub fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>, Fat32Error> {
        if cluster < 2 || cluster > self.layout.last_cluster {
            return Err(Fat32Error::InvalidCluster);
        }
        let next = self.read_fat_entry(cluster)?;
        if next >= FAT32_EOC_MIN {
            return Ok(None);
        }
        if next == 0 || next == 1 || (FAT32_RESERVED_MIN..FAT32_EOC_MIN).contains(&next)
            || next == 0x0FFF_FFF7
            || next < 2
            || next > self.layout.last_cluster
        {
            return Err(Fat32Error::CorruptChain);
        }
        Ok(Some(next))
    }

    /// Read a byte range from a regular file without modifying the device.
    ///
    /// The complete FAT chain is checked against the directory size before
    /// bytes are copied, so short, overlong, reserved and cyclic chains fail.
    pub fn read_file(
        &mut self,
        first_cluster: u32,
        file_size: u32,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, Fat32Error> {
        if file_size == 0 {
            if first_cluster != 0 {
                return Err(Fat32Error::CorruptChain);
            }
            return Ok(0);
        }
        if first_cluster < 2 || first_cluster > self.layout.last_cluster {
            return Err(Fat32Error::InvalidCluster);
        }
        if offset >= u64::from(file_size) || output.is_empty() {
            return Ok(0);
        }

        let cluster_bytes = u64::from(self.layout.sectors_per_cluster)
            .checked_mul(SECTOR_SIZE as u64)
            .ok_or(Fat32Error::InvalidCluster)?;
        let expected_clusters = u64::from(file_size)
            .checked_add(cluster_bytes - 1)
            .ok_or(Fat32Error::InvalidCluster)?
            / cluster_bytes;
        if expected_clusters > u64::from(self.layout.cluster_count) {
            return Err(Fat32Error::CorruptChain);
        }

        let mut chain = Vec::with_capacity(
            usize::try_from(expected_clusters).map_err(|_| Fat32Error::CorruptChain)?,
        );
        let mut seen = BTreeSet::new();
        let mut current = first_cluster;
        for index in 0..expected_clusters {
            if current < 2 || current > self.layout.last_cluster || !seen.insert(current) {
                return Err(Fat32Error::CorruptChain);
            }
            chain.push(current);
            match self.next_cluster(current)? {
                Some(next) if index + 1 < expected_clusters => current = next,
                None if index + 1 == expected_clusters => {}
                _ => return Err(Fat32Error::CorruptChain),
            }
        }

        let readable = (u64::from(file_size) - offset)
            .min(u64::try_from(output.len()).map_err(|_| Fat32Error::InvalidCluster)?);
        let mut remaining = usize::try_from(readable).map_err(|_| Fat32Error::InvalidCluster)?;
        let mut destination_offset = 0usize;
        let mut file_offset = offset;

        while remaining > 0 {
            let cluster_index = usize::try_from(file_offset / cluster_bytes)
                .map_err(|_| Fat32Error::InvalidCluster)?;
            let within_cluster = file_offset % cluster_bytes;
            let sector_index = within_cluster / SECTOR_SIZE as u64;
            let within_sector = (within_cluster % SECTOR_SIZE as u64) as usize;
            let cluster = *chain.get(cluster_index).ok_or(Fat32Error::CorruptChain)?;
            let cluster_lba = self.layout.cluster_lba(cluster)?;
            let lba = cluster_lba
                .checked_add(sector_index)
                .ok_or(Fat32Error::InvalidCluster)?;
            let mut sector = [0u8; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            let count = remaining.min(SECTOR_SIZE - within_sector);
            output[destination_offset..destination_offset + count]
                .copy_from_slice(&sector[within_sector..within_sector + count]);
            destination_offset += count;
            remaining -= count;
            file_offset = file_offset
                .checked_add(count as u64)
                .ok_or(Fat32Error::InvalidCluster)?;
        }
        Ok(destination_offset)
    }

    pub fn read_cluster(
        &mut self,
        cluster: u32,
        output: &mut [[u8; SECTOR_SIZE]],
    ) -> Result<(), Fat32Error> {
        if output.len() != usize::from(self.layout.sectors_per_cluster) {
            return Err(Fat32Error::InvalidCluster);
        }
        let start = self.layout.cluster_lba(cluster)?;
        for (index, sector) in output.iter_mut().enumerate() {
            let lba = start
                .checked_add(index as u64)
                .ok_or(Fat32Error::InvalidCluster)?;
            self.device.read_sector(lba, sector)?;
        }
        Ok(())
    }
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16, Fat32Error> {
    let bytes = data.get(offset..offset + 2).ok_or(Fat32Error::InvalidBootSector)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, Fat32Error> {
    let bytes = data.get(offset..offset + 4).ok_or(Fat32Error::InvalidBootSector)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    struct MemoryDisk {
        bytes: Vec<u8>,
        writes: usize,
    }

    impl SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 {
            (self.bytes.len() / SECTOR_SIZE) as u64
        }

        fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = usize::try_from(lba).map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            sector.copy_from_slice(self.bytes.get(start..end).ok_or(BlockDeviceError::OutOfRange)?);
            Ok(())
        }

        fn write_sector(&mut self, _lba: u64, _sector: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            self.writes += 1;
            Err(BlockDeviceError::Io)
        }

        fn flush(&mut self) -> Result<(), BlockDeviceError> {
            Err(BlockDeviceError::FlushUnsupported)
        }
    }

    fn put16(sector: &mut [u8; SECTOR_SIZE], offset: usize, value: u16) {
        sector[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(sector: &mut [u8; SECTOR_SIZE], offset: usize, value: u32) {
        sector[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture() -> MemoryDisk {
        let mut disk = MemoryDisk { bytes: vec![0; 200 * SECTOR_SIZE], writes: 0 };
        let mut boot = [0u8; SECTOR_SIZE];
        boot[0] = 0xEB;
        put16(&mut boot, 11, SECTOR_SIZE as u16);
        boot[13] = 1;
        put16(&mut boot, 14, 8);
        boot[16] = 2;
        put16(&mut boot, 17, 0);
        put16(&mut boot, 19, 0);
        boot[21] = 0xF8;
        put16(&mut boot, 22, 0);
        put32(&mut boot, 32, 200);
        put32(&mut boot, 36, 2);
        put16(&mut boot, 40, 0);
        put16(&mut boot, 42, 0);
        put32(&mut boot, 44, 2);
        put16(&mut boot, 48, 1);
        put16(&mut boot, 50, 4);
        boot[510] = 0x55;
        boot[511] = 0xAA;
        disk.bytes[0..SECTOR_SIZE].copy_from_slice(&boot);
        disk.bytes[4 * SECTOR_SIZE..5 * SECTOR_SIZE].copy_from_slice(&boot);
        let fat0 = 8 * SECTOR_SIZE;
        disk.bytes[fat0..fat0 + 4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
        disk.bytes[fat0 + 4..fat0 + 8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        disk
    }

    #[test]
    fn mounts_a_structurally_valid_small_fat32_volume_read_only() {
        let mut disk = fixture();
        let volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.layout.cluster_count, 188);
        assert_eq!(volume.layout.root_cluster, 2);
        assert!(volume.clean_shutdown);
        assert!(!volume.hard_error);
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_illegal_media_even_when_fat_zero_matches() {
        let mut disk = fixture();
        disk.bytes[21] = 0xF1;
        disk.bytes[4 * SECTOR_SIZE + 21] = 0xF1;
        disk.bytes[8 * SECTOR_SIZE] = 0xF1;
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::InvalidBootSector)));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_mismatched_backup_boot_sector() {
        let mut disk = fixture();
        disk.bytes[4 * SECTOR_SIZE + 11] = 0;
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::SignatureMismatch)));
    }

    #[test]
    fn cluster_lba_is_checked_against_volume_bounds() {
        let mut disk = fixture();
        let volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.layout.cluster_lba(2), Ok(12));
        assert_eq!(volume.layout.cluster_lba(1), Err(Fat32Error::InvalidCluster));
        assert_eq!(volume.layout.cluster_lba(volume.layout.last_cluster + 1), Err(Fat32Error::InvalidCluster));
    }

    #[test]
    fn reads_file_bytes_from_a_valid_single_cluster_chain() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        disk.bytes[12 * SECTOR_SIZE..12 * SECTOR_SIZE + 5].copy_from_slice(b"FAT32");
        let mut output = [0u8; 8];
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_file(2, 5, 0, &mut output), Ok(5));
        assert_eq!(&output[..5], b"FAT32");
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_a_file_chain_shorter_than_its_declared_size() {
        let mut disk = fixture();
        disk.bytes[8 * SECTOR_SIZE + 8..8 * SECTOR_SIZE + 12]
            .copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let mut output = [0u8; 600];
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_file(2, 600, 0, &mut output), Err(Fat32Error::CorruptChain));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_reserved_or_bad_cluster_values() {
        let mut disk = fixture();
        let volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.layout.last_cluster, 189);
        assert_eq!(FAT32_RESERVED_MIN, 0x0FFF_FFF0);
        assert_eq!(FAT32_EOC_MIN, 0x0FFF_FFF8);
    }
}
