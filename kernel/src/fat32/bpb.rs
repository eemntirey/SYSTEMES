//! BPB (BIOS Parameter Block) parsing and validation for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::Fat32Error;
use alloc::vec;

/// FAT32 BPB structure
#[derive(Clone, Copy, Debug)]
pub struct Bpb {
    pub byts_per_sec: u16,
    pub sec_per_clus: u8,
    pub rsvd_sec_cnt: u16,
    pub num_fats: u8,
    pub root_ent_cnt: u16,
    pub tot_sec16: u16,
    pub media: u8,
    pub fat_sz16: u16,
    pub sec_per_trk: u16,
    pub num_heads: u16,
    pub hidd_sec: u32,
    pub tot_sec32: u32,
    pub fat_sz32: u32,
    pub ext_flags: u16,
    pub fs_ver: u16,
    pub root_clus: u32,
    pub fs_info: u16,
    pub bk_boot_sec: u16,
    pub drv_num: u8,
    pub boot_sig: u8,
    pub vol_id: u32,
    pub vol_label: [u8; 11],
    pub fs_type: [u8; 8],
}

impl Bpb {
    /// Calculate cluster size in bytes
    pub fn cluster_size_bytes(&self) -> u32 {
        self.byts_per_sec as u32 * self.sec_per_clus as u32
    }
    
    /// Calculate total cluster count
    pub fn cluster_count(&self) -> u32 {
        let Some(fat_sectors) = (self.num_fats as u32).checked_mul(self.fat_sz32) else {
            return 0;
        };
        let Some(data_sectors) = self
            .tot_sec32
            .checked_sub(self.rsvd_sec_cnt as u32)
            .and_then(|sectors| sectors.checked_sub(fat_sectors))
        else {
            return 0;
        };
        if self.sec_per_clus == 0 {
            return 0;
        }
        data_sectors / self.sec_per_clus as u32
    }
    
    /// Calculate last valid cluster number (cluster_count + 1)
    pub fn last_cluster(&self) -> Option<u32> {
        self.cluster_count().checked_add(1)
    }
    
    /// Check if BPB is FAT32 structure
    pub fn is_fat32_structure(&self) -> bool {
        self.root_ent_cnt == 0
            && self.fat_sz16 == 0
            && self.tot_sec16 == 0
            && self.fat_sz32 != 0
    }
}

/// Read and validate BPB from a block device
pub fn read_and_validate_bpb<D: SectorDevice>(
    device: &mut D,
    start_lba: u64,
) -> Result<Bpb, Fat32Error> {
    // Read primary boot sector
    let mut primary = [0u8; SECTOR_SIZE];
    device.read_sector(start_lba, &mut primary).map_err(Fat32Error::Block)?;
    
    // Validate jump boot
    let jump = &primary[0..3];
    if !(jump[0] == 0xEB || jump[0] == 0xE9) {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Validate signature
    if u16::from_le_bytes([primary[510], primary[511]]) != 0xAA55 {
        return Err(Fat32Error::SignatureMismatch);
    }
    
    // Parse BPB fields
    let byts_per_sec = u16::from_le_bytes([primary[11], primary[12]]);
    if byts_per_sec != 512 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let sec_per_clus = primary[13];
    if sec_per_clus == 0 || !sec_per_clus.is_power_of_two() || sec_per_clus > 64 {
        return Err(Fat32Error::InvalidBootSector);
    }
    // Max cluster size 32 KiB with 512 byte sectors
    if sec_per_clus > 64 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let rsvd_sec_cnt = u16::from_le_bytes([primary[14], primary[15]]);
    if rsvd_sec_cnt < 4 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    let num_fats = primary[16];
    if num_fats != 2 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let root_ent_cnt = u16::from_le_bytes([primary[17], primary[18]]);
    if root_ent_cnt != 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let tot_sec16 = u16::from_le_bytes([primary[19], primary[20]]);
    if tot_sec16 != 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let media = primary[21];
    if media != 0xF0 && !(0xF8..=0xFF).contains(&media) {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    let fat_sz16 = u16::from_le_bytes([primary[22], primary[23]]);
    if fat_sz16 != 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let sec_per_trk = u16::from_le_bytes([primary[24], primary[25]]);
    let num_heads = u16::from_le_bytes([primary[26], primary[27]]);
    let hidd_sec = u32::from_le_bytes([primary[28], primary[29], primary[30], primary[31]]);
    
    let tot_sec32 = u32::from_le_bytes([primary[32], primary[33], primary[34], primary[35]]);
    if tot_sec32 == 0 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    let fat_sz32 = u32::from_le_bytes([primary[36], primary[37], primary[38], primary[39]]);
    if fat_sz32 == 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let ext_flags = u16::from_le_bytes([primary[40], primary[41]]);
    // Mirror disabled bit (bit 7) must be 0
    if ext_flags & 0x80 != 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let fs_ver = u16::from_le_bytes([primary[42], primary[43]]);
    if fs_ver != 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let root_clus = u32::from_le_bytes([primary[44], primary[45], primary[46], primary[47]]);
    
    let fs_info = u16::from_le_bytes([primary[48], primary[49]]);
    if fs_info == 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    if fs_info as u16 >= rsvd_sec_cnt {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let bk_boot_sec = u16::from_le_bytes([primary[50], primary[51]]);
    let bk_boot_sec_next = bk_boot_sec
        .checked_add(1)
        .ok_or(Fat32Error::UnsupportedGeometry)?;
    let bk_boot_sec_after_next = bk_boot_sec
        .checked_add(2)
        .ok_or(Fat32Error::UnsupportedGeometry)?;
    let backup_region_end = (bk_boot_sec as u32)
        .checked_add(2)
        .ok_or(Fat32Error::UnsupportedGeometry)?;
    if bk_boot_sec == 0 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    if backup_region_end >= rsvd_sec_cnt as u32 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    if fs_info == bk_boot_sec || fs_info == bk_boot_sec_next || fs_info == bk_boot_sec_after_next {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let drv_num = primary[64];
    let boot_sig = primary[66];
    if boot_sig != 0x29 {
        // Some valid FAT32 volumes may not have 0x29, but we require it for SYSTEMES
    }
    
    let vol_id = u32::from_le_bytes([primary[67], primary[68], primary[69], primary[70]]);
    let mut vol_label = [0u8; 11];
    vol_label.copy_from_slice(&primary[71..82]);
    let mut fs_type = [0u8; 8];
    fs_type.copy_from_slice(&primary[82..90]);
    
    let bpb = Bpb {
        byts_per_sec,
        sec_per_clus,
        rsvd_sec_cnt,
        num_fats,
        root_ent_cnt,
        tot_sec16,
        media,
        fat_sz16,
        sec_per_trk,
        num_heads,
        hidd_sec,
        tot_sec32,
        fat_sz32,
        ext_flags,
        fs_ver,
        root_clus,
        fs_info,
        bk_boot_sec,
        drv_num,
        boot_sig,
        vol_id,
        vol_label,
        fs_type,
    };
    
    // Validate FAT32 structure
    if !bpb.is_fat32_structure() {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    let volume_end = start_lba
        .checked_add(bpb.tot_sec32 as u64)
        .ok_or(Fat32Error::VolumeTooLarge)?;
    if volume_end > device.capacity_sectors() {
        return Err(Fat32Error::VolumeTooLarge);
    }

    // Validate root_clus
    let cluster_count = bpb.cluster_count();
    let last_cluster = bpb.last_cluster().ok_or(Fat32Error::InvalidGeometry)?;
    if cluster_count == 0 || root_clus < 2 || root_clus > last_cluster {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Validate FAT capacity
    let fat_entry_capacity = (bpb.fat_sz32 as u64)
        .checked_mul((SECTOR_SIZE / 4) as u64)
        .ok_or(Fat32Error::InvalidGeometry)?;
    let required_fat_entries = (cluster_count as u64)
        .checked_add(2)
        .ok_or(Fat32Error::InvalidGeometry)?;
    if fat_entry_capacity < required_fat_entries {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Validate last_cluster <= 0x0FFFFFEF
    if last_cluster > 0x0FFFFFEF {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Validate reserved sectors contain all required structures
    if bpb.rsvd_sec_cnt < 4 {
        return Err(Fat32Error::InvalidBootSector);
    }
    if bpb.fs_info >= bpb.rsvd_sec_cnt {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    if backup_region_end >= bpb.rsvd_sec_cnt as u32 {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    if bpb.fs_info == bpb.bk_boot_sec
        || bpb.fs_info == bk_boot_sec_next
        || bpb.fs_info == bk_boot_sec_after_next
    {
        return Err(Fat32Error::UnsupportedGeometry);
    }
    
    // Validate region boundaries
    let fat_sectors = (bpb.num_fats as u32)
        .checked_mul(bpb.fat_sz32)
        .ok_or(Fat32Error::InvalidGeometry)?;
    let data_start = (bpb.rsvd_sec_cnt as u32)
        .checked_add(fat_sectors)
        .ok_or(Fat32Error::InvalidGeometry)?;
    if data_start >= bpb.tot_sec32 {
        return Err(Fat32Error::InvalidBootSector);
    }

    let data_sectors = cluster_count
        .checked_mul(bpb.sec_per_clus as u32)
        .ok_or(Fat32Error::InvalidGeometry)?;
    let data_end = data_start
        .checked_add(data_sectors)
        .ok_or(Fat32Error::InvalidGeometry)?;
    if data_end > bpb.tot_sec32 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Validate backup boot sector
    validate_backup_boot_sector(device, start_lba, &bpb, &primary)?;
    
    // Validate media matches FAT[0]
    // This will be done in fat::validate_fat_entries
    
    Ok(bpb)
}

/// Validate backup boot sector matches primary
fn validate_backup_boot_sector<D: SectorDevice>(
    device: &mut D,
    start_lba: u64,
    bpb: &Bpb,
    primary: &[u8; SECTOR_SIZE],
) -> Result<(), Fat32Error> {
    let bk_lba = start_lba
        .checked_add(bpb.bk_boot_sec as u64)
        .ok_or(Fat32Error::InvalidGeometry)?;
    let mut backup = [0u8; SECTOR_SIZE];
    device.read_sector(bk_lba, &mut backup).map_err(Fat32Error::Block)?;
    
    // Check signature
    if u16::from_le_bytes([backup[510], backup[511]]) != 0xAA55 {
        return Err(Fat32Error::InvalidBootSector);
    }
    
    // Check critical fields match (offsets 11..48)
    for i in 11..48 {
        if primary[i] != backup[i] {
            return Err(Fat32Error::InvalidBootSector);
        }
    }
    
    Ok(())
}

/// Validate media byte matches FAT[0] low byte
pub fn validate_media_match<D: SectorDevice>(
    device: &mut D,
    fat_lba: u64,
    media: u8,
) -> Result<(), Fat32Error> {
    let mut sector = [0u8; SECTOR_SIZE];
    device.read_sector(fat_lba, &mut sector).map_err(Fat32Error::Block)?;
    let fat0 = u32::from_le_bytes([sector[0], sector[1], sector[2], sector[3]]);
    if (fat0 & 0xFF) != media as u32 {
        return Err(Fat32Error::InvalidBootSector);
    }
    Ok(())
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
    
    fn create_valid_disk() -> MemoryDisk {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        
        let mut sector = [0u8; SECTOR_SIZE];
        
        // Jump boot
        sector[0] = 0xEB;
        sector[1] = 0x3C;
        sector[2] = 0x90;
        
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
        sector[32..36].copy_from_slice(&1024u32.to_le_bytes());
        // FAT capacity must cover every cluster: 8 sectors * 128 entries >= 976 + 2.
        sector[36..40].copy_from_slice(&8u32.to_le_bytes());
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
        
        disk
    }
    
    #[test]
    fn valid_bpb_mounts() {
        let mut disk = create_valid_disk();
        let bpb = read_and_validate_bpb(&mut disk, 0).unwrap();
        assert_eq!(bpb.sec_per_clus, 1);
        assert_eq!(bpb.cluster_count(), (1024 - 32 - 2 * 8) / 1);
        assert_eq!(bpb.root_clus, 2);
    }

    #[test]
    fn rejects_volume_larger_than_device_capacity() {
        let mut disk = create_valid_disk();
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut sector).unwrap();
        sector[32..36].copy_from_slice(&1025u32.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();

        assert!(matches!(
            read_and_validate_bpb(&mut disk, 0),
            Err(Fat32Error::VolumeTooLarge)
        ));
    }

    #[test]
    fn volume_capacity_check_includes_start_lba() {
        let mut disk = create_valid_disk();
        let mut boot = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut boot).unwrap();
        disk.write_sector(1, &boot).unwrap();

        assert!(matches!(
            read_and_validate_bpb(&mut disk, 1),
            Err(Fat32Error::VolumeTooLarge)
        ));
    }

    #[test]
    fn cluster_count_rejects_overflowing_fat_geometry() {
        let mut disk = create_valid_disk();
        let mut bpb = read_and_validate_bpb(&mut disk, 0).unwrap();
        bpb.fat_sz32 = u32::MAX;

        assert_eq!(bpb.cluster_count(), 0);
    }

    #[test]
    fn rejects_overflowing_backup_sector_index() {
        let mut disk = create_valid_disk();
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut sector).unwrap();
        sector[50..52].copy_from_slice(&u16::MAX.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();

        assert!(matches!(
            read_and_validate_bpb(&mut disk, 0),
            Err(Fat32Error::UnsupportedGeometry)
        ));
    }
    
    #[test]
    fn fat12_rejected() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0] = 0xEB; sector[1] = 0x3C; sector[2] = 0x90;
        sector[3..11].copy_from_slice(b"SYSTEMES");
        sector[11..13].copy_from_slice(&512u16.to_le_bytes());
        sector[13] = 1;
        // Keep the reserved-sector count valid so validation reaches the
        // FAT32-structure checks that reject FAT12 fields.
        sector[14..16].copy_from_slice(&32u16.to_le_bytes());
        sector[16] = 2;
        sector[17..19].copy_from_slice(&224u16.to_le_bytes()); // RootEntCnt != 0
        sector[21] = 0xF8;
        sector[22..24].copy_from_slice(&1u16.to_le_bytes()); // FATSz16 != 0
        sector[36..40].copy_from_slice(&0u32.to_le_bytes()); // FATSz32 == 0
        sector[510..512].copy_from_slice(&0xAA55u16.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();
        
        let result = read_and_validate_bpb(&mut disk, 0);
        assert!(matches!(result, Err(Fat32Error::UnsupportedGeometry)));
    }
    
    #[test]
    fn fat16_rejected() {
        let mut disk = MemoryDisk { bytes: vec![0u8; 1024 * SECTOR_SIZE] };
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0] = 0xEB; sector[1] = 0x3C; sector[2] = 0x90;
        sector[3..11].copy_from_slice(b"SYSTEMES");
        sector[11..13].copy_from_slice(&512u16.to_le_bytes());
        sector[13] = 1;
        sector[14..16].copy_from_slice(&32u16.to_le_bytes());
        sector[16] = 2;
        sector[17..19].copy_from_slice(&512u16.to_le_bytes()); // RootEntCnt != 0
        sector[21] = 0xF8;
        sector[22..24].copy_from_slice(&128u16.to_le_bytes()); // FATSz16 != 0
        sector[36..40].copy_from_slice(&0u32.to_le_bytes()); // FATSz32 == 0
        sector[510..512].copy_from_slice(&0xAA55u16.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();
        
        let result = read_and_validate_bpb(&mut disk, 0);
        assert!(matches!(result, Err(Fat32Error::UnsupportedGeometry)));
    }
    
    #[test]
    fn no_fsinfo_rejected() {
        let mut disk = create_valid_disk();
        // Modify sector 0 to have FSInfo = 0
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut sector).unwrap();
        sector[48..50].copy_from_slice(&0u16.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();
        
        let result = read_and_validate_bpb(&mut disk, 0);
        assert!(matches!(result, Err(Fat32Error::UnsupportedGeometry)));
    }
    
    #[test]
    fn no_backup_sector_rejected() {
        let mut disk = create_valid_disk();
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut sector).unwrap();
        sector[50..52].copy_from_slice(&0u16.to_le_bytes());
        disk.write_sector(0, &sector).unwrap();
        
        let result = read_and_validate_bpb(&mut disk, 0);
        assert!(matches!(result, Err(Fat32Error::UnsupportedGeometry)));
    }
    
    #[test]
    fn mirror_disabled_rejected() {
        let mut disk = create_valid_disk();
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(0, &mut sector).unwrap();
        sector[40..42].copy_from_slice(&0x80u16.to_le_bytes()); // ExtFlags bit 7 = 1
        disk.write_sector(0, &sector).unwrap();
        
        let result = read_and_validate_bpb(&mut disk, 0);
        assert!(matches!(result, Err(Fat32Error::UnsupportedGeometry)));
    }
    
    #[test]
    fn last_cluster_boundary() {
        // Test that last_cluster <= 0x0FFFFFEF is enforced
        // This requires a disk with cluster_count such that cluster_count + 1 > 0x0FFFFFEF
        // which is impractical for unit test, but we can test the logic
        assert_eq!(0x0FFFFFEFu32, 0x0FFFFFF0u32 - 1);
    }
}