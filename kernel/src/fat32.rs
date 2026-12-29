//! Read-only FAT32 volume parser and sector-backed reader.
//!
//! WP2.2-B deliberately exposes no mutation API. SYSFS1/SYSFS2 remain separate
//! backends and continue to use their existing code paths.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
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
    DirectoryTooLarge,
    InvalidDirectoryEntry,
    DirectoryEndMarkerMissing,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fat32DirEntry {
    pub name: String,
    pub short_name: [u8; 11],
    pub attributes: u8,
    pub first_cluster: u32,
    pub size: u32,
}

impl Fat32DirEntry {
    pub fn is_directory(&self) -> bool {
        self.attributes & 0x10 != 0
    }
}

struct PendingLfn {
    units: Vec<u16>,
    total_slots: u8,
    expected_order: u8,
    checksum: u8,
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
            || backup[11..50] != boot[11..50]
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

    /// List a directory by its first cluster. Deleted entries and volume
    /// labels are skipped; malformed LFN sequences never produce partial names.
    pub fn read_dir(&mut self, first_cluster: u32) -> Result<Vec<Fat32DirEntry>, Fat32Error> {
        if first_cluster < 2 || first_cluster > self.layout.last_cluster {
            return Err(Fat32Error::InvalidCluster);
        }
        let mut entries = Vec::new();
        let mut visited = BTreeSet::new();
        let mut slots_scanned = 0usize;
        let mut current = first_cluster;
        let mut pending_lfn: Option<PendingLfn> = None;
        let mut invalid_lfn = false;
        loop {
            if !visited.insert(current) || visited.len() > self.layout.cluster_count as usize {
                return Err(Fat32Error::CorruptChain);
            }
            let next_cluster = self.next_cluster(current)?;
            let mut sectors = vec![[0u8; SECTOR_SIZE]; usize::from(self.layout.sectors_per_cluster)];
            self.read_cluster(current, &mut sectors)?;
            let mut end_of_directory = false;

            'cluster: for sector in &sectors {
                for slot in sector.chunks_exact(32) {
                    slots_scanned = slots_scanned.checked_add(1).ok_or(Fat32Error::DirectoryTooLarge)?;
                    if slots_scanned > 65_536 {
                        return Err(Fat32Error::DirectoryTooLarge);
                    }
                    let first = slot[0];
                    if first == 0x00 {
                        end_of_directory = true;
                        break 'cluster;
                    }
                    if first == 0xE5 {
                        pending_lfn = None;
                        invalid_lfn = false;
                        continue;
                    }
                    let attributes = slot[11];
                    if attributes == 0x0F {
                        if !lfn_slot_valid(slot) {
                            pending_lfn = None;
                            invalid_lfn = true;
                            continue;
                        }
                        let order = slot[0];
                        let ordinal = order & 0x1F;
                        if order & 0x40 != 0 {
                            if pending_lfn.is_some() || ordinal == 0 || ordinal > 20 || order & 0xA0 != 0 {
                                pending_lfn = None;
                                invalid_lfn = true;
                                continue;
                            }
                            let mut units = vec![0xFFFF; usize::from(ordinal) * 13];
                            copy_lfn_units(slot, &mut units, ordinal, ordinal)?;
                            pending_lfn = Some(PendingLfn {
                                units,
                                total_slots: ordinal,
                                expected_order: ordinal.saturating_sub(1),
                                checksum: slot[13],
                            });
                            invalid_lfn = false;
                        } else {
                            let sequence_matches = pending_lfn.as_ref().map(|pending| {
                                ordinal != 0
                                    && ordinal == pending.expected_order
                                    && slot[13] == pending.checksum
                            }) == Some(true);
                            if !sequence_matches {
                                pending_lfn = None;
                                invalid_lfn = true;
                                continue;
                            }
                            if let Some(pending) = pending_lfn.as_mut() {
                                copy_lfn_units(slot, &mut pending.units, ordinal, pending.total_slots)?;
                                pending.expected_order = pending.expected_order.saturating_sub(1);
                            }
                        }
                        continue;
                    }

                    if attributes & 0x08 != 0 {
                        pending_lfn = None;
                        invalid_lfn = false;
                        continue;
                    }
                    let short_name: [u8; 11] = slot[..11]
                        .try_into()
                        .map_err(|_| Fat32Error::InvalidDirectoryEntry)?;
                    let short_display = decode_short_name(&short_name, slot[12]).ok();
                    let long_display = if let Some(pending) = pending_lfn.take() {
                        if pending.expected_order != 0
                            || lfn_checksum(&short_name) != pending.checksum
                        {
                            continue;
                        }
                        match decode_lfn(&pending.units) {
                            Some(name) => Some(name),
                            None => continue,
                        }
                    } else if invalid_lfn {
                        invalid_lfn = false;
                        continue;
                    } else {
                        None
                    };
                    let name = match long_display {
                        Some(name) => name,
                        None => match short_display {
                            Some(name) => name,
                            None => continue,
                        },
                    };
                    if name == "." || name == ".." {
                        continue;
                    }
                    let high = u32::from(u16::from_le_bytes([slot[20], slot[21]]));
                    let low = u32::from(u16::from_le_bytes([slot[26], slot[27]]));
                    let first_cluster = ((high << 16) | low) & FAT32_VALUE_MASK;
                    let size = u32::from_le_bytes([slot[28], slot[29], slot[30], slot[31]]);
                    let is_directory = attributes & 0x10 != 0;
                    if (is_directory && (first_cluster < 2 || first_cluster > self.layout.last_cluster))
                        || (!is_directory && size > 0 && (first_cluster < 2 || first_cluster > self.layout.last_cluster))
                        || (!is_directory && size == 0 && first_cluster != 0)
                    {
                        continue;
                    }
                    entries.push(Fat32DirEntry {
                        name,
                        short_name,
                        attributes,
                        first_cluster,
                        size,
                    });
                }
            }
            if end_of_directory {
                break;
            }
            match next_cluster {
                Some(next) => current = next,
                None => return Err(Fat32Error::DirectoryEndMarkerMissing),
            }
        }
        Ok(entries)
    }

    /// Read a byte range from a regular file without modifying the device.
    ///
    /// The complete FAT chain is walked to the length implied by FileSize.
    /// On any error the caller must discard the output buffer, which may have
    /// received a prefix before a later chain or device error is discovered.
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

        let readable = (u64::from(file_size) - offset)
            .min(u64::try_from(output.len()).map_err(|_| Fat32Error::InvalidCluster)?);
        let read_end = offset
            .checked_add(readable)
            .ok_or(Fat32Error::InvalidCluster)?;
        let mut copied = 0usize;
        let mut current = first_cluster;

        // The chain is walked in full and must terminate exactly after the
        // number of clusters implied by FileSize. A cycle cannot reach EOC.
        for index in 0..expected_clusters {
            if current < 2 || current > self.layout.last_cluster {
                return Err(Fat32Error::CorruptChain);
            }
            let next = self.next_cluster(current)?;
            let cluster_start = index
                .checked_mul(cluster_bytes)
                .ok_or(Fat32Error::InvalidCluster)?;
            let cluster_end = cluster_start
                .checked_add(cluster_bytes)
                .ok_or(Fat32Error::InvalidCluster)?;
            let copy_start = offset.max(cluster_start);
            let copy_end = read_end.min(cluster_end);

            if copy_start < copy_end {
                let cluster_lba = self.layout.cluster_lba(current)?;
                let mut file_pos = copy_start;
                while file_pos < copy_end {
                    let within_cluster = file_pos - cluster_start;
                    let sector_index = within_cluster / SECTOR_SIZE as u64;
                    let within_sector = (within_cluster % SECTOR_SIZE as u64) as usize;
                    let lba = cluster_lba
                        .checked_add(sector_index)
                        .ok_or(Fat32Error::InvalidCluster)?;
                    let mut sector = [0u8; SECTOR_SIZE];
                    self.device.read_sector(lba, &mut sector)?;
                    let count = usize::try_from(
                        (copy_end - file_pos).min((SECTOR_SIZE - within_sector) as u64),
                    )
                    .map_err(|_| Fat32Error::InvalidCluster)?;
                    output[copied..copied + count]
                        .copy_from_slice(&sector[within_sector..within_sector + count]);
                    copied += count;
                    file_pos = file_pos
                        .checked_add(count as u64)
                        .ok_or(Fat32Error::InvalidCluster)?;
                }
            }

            match next {
                Some(next) if index + 1 < expected_clusters => current = next,
                None if index + 1 == expected_clusters => {}
                _ => return Err(Fat32Error::CorruptChain),
            }
        }
        Ok(copied)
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

fn lfn_slot_valid(slot: &[u8]) -> bool {
    slot.len() == 32
        && slot[11] == 0x0F
        && (slot[0] & 0xA0) == 0
        && slot[12] == 0
        && slot[26] == 0
        && slot[27] == 0
}

fn copy_lfn_units(slot: &[u8], output: &mut [u16], ordinal: u8, total_slots: u8) -> Result<(), Fat32Error> {
    let start = usize::from(total_slots.checked_sub(ordinal).ok_or(Fat32Error::InvalidDirectoryEntry)?)
        .checked_mul(13)
        .ok_or(Fat32Error::InvalidDirectoryEntry)?;
    let end = start.checked_add(13).ok_or(Fat32Error::InvalidDirectoryEntry)?;
    let target = output.get_mut(start..end).ok_or(Fat32Error::InvalidDirectoryEntry)?;
    let offsets = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for (index, offset) in offsets.iter().enumerate() {
        target[index] = u16::from_le_bytes([slot[*offset], slot[*offset + 1]]);
    }
    Ok(())
}

fn lfn_checksum(short_name: &[u8; 11]) -> u8 {
    short_name.iter().fold(0u8, |sum, byte| {
        sum.rotate_right(1).wrapping_add(*byte)
    })
}

fn decode_lfn(units: &[u16]) -> Option<String> {
    let length = if let Some(end) = units.iter().position(|unit| *unit == 0) {
        if end == 0 || units[end + 1..].iter().any(|unit| *unit != 0xFFFF) {
            return None;
        }
        end
    } else {
        if units.iter().any(|unit| *unit == 0xFFFF) {
            return None;
        }
        units.len()
    };
    if length == 0 || length > 255 {
        return None;
    }
    let name_units = &units[..length];
    if name_units.iter().any(|unit| {
        *unit == 0xFFFF
            || (0x0001..=0x001F).contains(unit)
            || (0xD800..=0xDFFF).contains(unit)
            || matches!(*unit, 0x0022 | 0x002A | 0x002F | 0x003A | 0x003C | 0x003E | 0x003F | 0x005C | 0x007C)
    }) {
        return None;
    }
    let name = String::from_utf16(name_units).ok()?;
    if name == "." || name == ".." || name.ends_with('.') {
        return None;
    }
    Some(name)
}

// FAT short names use the OEM code page (CP437 for this reader's
// documented baseline), not UTF-8. Keep all 128 high-byte mappings so a
// valid short-only directory entry is never silently hidden.
const CP437_HIGH: &str =
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■ ";

fn decode_oem_component(bytes: &[u8]) -> Result<String, Fat32Error> {
    let mut output = String::new();
    for byte in bytes {
        let character = if *byte < 0x80 {
            char::from(*byte)
        } else {
            CP437_HIGH
                .chars()
                .nth(usize::from(*byte - 0x80))
                .ok_or(Fat32Error::InvalidDirectoryEntry)?
        };
        output.push(character);
    }
    Ok(output)
}

fn decode_short_name(raw: &[u8; 11], case_flags: u8) -> Result<String, Fat32Error> {
    let mut base = raw[..8].to_vec();
    let mut extension = raw[8..].to_vec();
    while base.last() == Some(&b' ') {
        base.pop();
    }
    while extension.last() == Some(&b' ') {
        extension.pop();
    }
    if base.is_empty() {
        return Err(Fat32Error::InvalidDirectoryEntry);
    }
    if base[0] == 0x05 {
        base[0] = 0xE5;
    }
    let mut base_text = decode_oem_component(&base)?;
    let mut extension_text = decode_oem_component(&extension)?;
    if case_flags & 0x08 != 0 {
        base_text = base_text.to_lowercase();
    }
    if case_flags & 0x10 != 0 {
        extension_text = extension_text.to_lowercase();
    }
    if extension_text.is_empty() {
        Ok(base_text)
    } else {
        Ok(alloc::format!("{}.{}", base_text, extension_text))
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
    fn decodes_oem_cp437_short_names_instead_of_dropping_them() {
        let mut raw = *b"READ    TXT";
        raw[4] = 0x90; // CP437 É
        assert_eq!(decode_short_name(&raw, 0).unwrap(), "READÉ.TXT");
        assert_eq!(decode_short_name(&raw, 0x08).unwrap(), "readé.TXT");
    }

    #[test]
    fn exposes_clean_shutdown_and_hard_error_bits_with_fat32_polarity() {
        let mut disk = fixture();
        let fat1 = 8 * SECTOR_SIZE + 4;
        let status = 0x0FFF_FFFFu32 & !FAT32_CLEAN_SHUTDOWN & !FAT32_HARD_ERROR;
        disk.bytes[fat1..fat1 + 4].copy_from_slice(&status.to_le_bytes());
        let volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert!(!volume.clean_shutdown);
        assert!(volume.hard_error);
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_corrupt_fat_zero_and_fat_one_reserved_entries_at_mount() {
        for (offset, value) in [(0usize, 0x0FFF_FFF7u32), (4usize, 0x0FFF_FFF8u32)] {
            let mut disk = fixture();
            let fat = 8 * SECTOR_SIZE;
            disk.bytes[fat + offset..fat + offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::CorruptFat)));
            assert_eq!(disk.writes, 0);
        }
    }

    #[test]
    fn rejects_a_volume_extending_beyond_device_capacity() {
        let mut disk = fixture();
        disk.bytes[32..36].copy_from_slice(&201u32.to_le_bytes());
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::VolumeTooLarge)));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_a_fat_too_small_for_the_declared_cluster_count() {
        let mut disk = fixture();
        disk.bytes[36..40].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::InvalidBootSector)));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_overlapping_fsinfo_and_backup_boot_geometry() {
        let mut disk = fixture();
        disk.bytes[48..50].copy_from_slice(&4u16.to_le_bytes());
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::InvalidBootSector)));
        assert_eq!(disk.writes, 0);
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
        disk.bytes[4 * SECTOR_SIZE + 12] = 0;
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::SignatureMismatch)));
    }

    #[test]
    fn rejects_backup_fsinfo_high_byte_mismatch() {
        let mut disk = fixture();
        disk.bytes[4 * SECTOR_SIZE + 49] ^= 1;
        assert!(matches!(Fat32Volume::mount(&mut disk, 0), Err(Fat32Error::SignatureMismatch)));
        assert_eq!(disk.writes, 0);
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
    fn decodes_multi_slot_lfn_fragments_in_logical_order() {
        let mut disk = fixture();
        disk.bytes[8 * SECTOR_SIZE + 8..8 * SECTOR_SIZE + 12]
            .copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let directory = 12 * SECTOR_SIZE;
        let short_name = *b"LONGER~1TXT";
        let units: Vec<u16> = "Longer filename.txt".encode_utf16().collect();
        assert_eq!(units.len(), 19);
        let offsets = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (slot_index, ordinal) in [(0usize, 2u8), (1usize, 1u8)] {
            let mut lfn = [0u8; 32];
            lfn[0] = ordinal | if ordinal == 2 { 0x40 } else { 0 };
            lfn[11] = 0x0F;
            lfn[13] = lfn_checksum(&short_name);
            let start = usize::from(2 - ordinal) * 13;
            for index in 0..13 {
                let unit = if start + index < units.len() {
                    units[start + index]
                } else if start + index == units.len() {
                    0
                } else {
                    0xFFFF
                };
                let offset = offsets[index];
                lfn[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
            }
            let target = directory + slot_index * 32;
            disk.bytes[target..target + 32].copy_from_slice(&lfn);
        }
        disk.bytes[directory + 64..directory + 75].copy_from_slice(&short_name);
        disk.bytes[directory + 75] = 0x20;
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        let entries = volume.read_dir(2).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Longer filename.txt");
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn accepts_an_lfn_sequence_split_across_directory_clusters() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&3u32.to_le_bytes());
        disk.bytes[fat + 12..fat + 16].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let short_name = *b"LONGFI~1TXT";
        let mut lfn = [0u8; 32];
        lfn[0] = 0x41;
        lfn[11] = 0x0F;
        lfn[13] = lfn_checksum(&short_name);
        let units: Vec<u16> = "Long File.txt".encode_utf16().collect();
        let offsets = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (unit, offset) in units.iter().zip(offsets.iter()) {
            lfn[*offset..*offset + 2].copy_from_slice(&unit.to_le_bytes());
        }
        let first_cluster = 12 * SECTOR_SIZE;
        disk.bytes[first_cluster..first_cluster + SECTOR_SIZE].fill(0xE5);
        disk.bytes[first_cluster + 15 * 32..first_cluster + 16 * 32].copy_from_slice(&lfn);
        let second_cluster = 13 * SECTOR_SIZE;
        disk.bytes[second_cluster..second_cluster + 11].copy_from_slice(&short_name);
        disk.bytes[second_cluster + 11] = 0x20;
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        let entries = volume.read_dir(2).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Long File.txt");
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn ignores_an_lfn_whose_checksum_does_not_match_the_short_entry() {
        let mut disk = fixture();
        disk.bytes[8 * SECTOR_SIZE + 8..8 * SECTOR_SIZE + 12]
            .copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let directory = 12 * SECTOR_SIZE;
        let short_name = *b"LONGFI~1TXT";
        let mut lfn = [0u8; 32];
        lfn[0] = 0x41;
        lfn[11] = 0x0F;
        lfn[13] = lfn_checksum(&short_name).wrapping_add(1);
        let units: Vec<u16> = "Long File.txt".encode_utf16().collect();
        let offsets = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (unit, offset) in units.iter().zip(offsets.iter()) {
            lfn[*offset..*offset + 2].copy_from_slice(&unit.to_le_bytes());
        }
        disk.bytes[directory..directory + 32].copy_from_slice(&lfn);
        disk.bytes[directory + 32..directory + 43].copy_from_slice(&short_name);
        disk.bytes[directory + 43] = 0x20;
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert!(volume.read_dir(2).unwrap().is_empty());
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_a_directory_chain_cycle() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&3u32.to_le_bytes());
        disk.bytes[fat + 12..fat + 16].copy_from_slice(&2u32.to_le_bytes());
        let directory = 12 * SECTOR_SIZE;
        disk.bytes[directory..directory + SECTOR_SIZE].fill(0xE5);
        disk.bytes[13 * SECTOR_SIZE..14 * SECTOR_SIZE].fill(0xE5);
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_dir(2), Err(Fat32Error::CorruptChain));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_a_directory_without_an_end_marker() {
        let mut disk = fixture();
        disk.bytes[8 * SECTOR_SIZE + 8..8 * SECTOR_SIZE + 12]
            .copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        disk.bytes[12 * SECTOR_SIZE..13 * SECTOR_SIZE].fill(0xE5);
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_dir(2), Err(Fat32Error::DirectoryEndMarkerMissing));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn reads_a_file_across_cluster_boundaries() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&3u32.to_le_bytes());
        disk.bytes[fat + 12..fat + 16].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        disk.bytes[12 * SECTOR_SIZE..13 * SECTOR_SIZE].fill(b'A');
        disk.bytes[13 * SECTOR_SIZE..14 * SECTOR_SIZE].fill(b'B');
        let mut output = [0u8; 100];
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_file(2, 600, 500, &mut output), Ok(100));
        assert_eq!(&output[..12], &[b'A'; 12]);
        assert_eq!(&output[12..], &[b'B'; 88]);
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn rejects_a_cyclic_file_chain() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&3u32.to_le_bytes());
        disk.bytes[fat + 12..fat + 16].copy_from_slice(&2u32.to_le_bytes());
        let mut output = [0u8; 1024];
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.read_file(2, 1024, 0, &mut output), Err(Fat32Error::CorruptChain));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn decodes_a_complete_lfn_without_a_terminator_when_length_is_thirteen() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let directory = 12 * SECTOR_SIZE;
        let short_name = *b"LONGFI~1TXT";
        let mut lfn = [0u8; 32];
        lfn[0] = 0x41;
        lfn[11] = 0x0F;
        lfn[13] = lfn_checksum(&short_name);
        let units: Vec<u16> = "Long File.txt".encode_utf16().collect();
        assert_eq!(units.len(), 13);
        let offsets = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (unit, offset) in units.iter().zip(offsets.iter()) {
            lfn[*offset..*offset + 2].copy_from_slice(&unit.to_le_bytes());
        }
        disk.bytes[directory..directory + 32].copy_from_slice(&lfn);
        disk.bytes[directory + 32..directory + 43].copy_from_slice(&short_name);
        disk.bytes[directory + 43] = 0x20;
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        let entries = volume.read_dir(2).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Long File.txt");
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn reads_short_directory_entries_without_writing() {
        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        let directory = 12 * SECTOR_SIZE;
        disk.bytes[directory..directory + 11].copy_from_slice(b"HELLO   TXT");
        disk.bytes[directory + 11] = 0x20;
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        let entries = volume.read_dir(2).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "HELLO.TXT");
        assert_eq!(entries[0].size, 0);
        assert_eq!(disk.writes, 0);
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
    fn rejects_reserved_bad_free_and_out_of_range_chain_values() {
        for value in [0u32, 1, 0x0FFF_FFF0, 0x0FFF_FFF6, 0x0FFF_FFF7, 190] {
            let mut disk = fixture();
            let fat = 8 * SECTOR_SIZE;
            disk.bytes[fat + 8..fat + 12].copy_from_slice(&value.to_le_bytes());
            let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
            assert_eq!(volume.next_cluster(2), Err(Fat32Error::CorruptChain), "value={value:#x}");
            assert_eq!(disk.writes, 0);
        }

        let mut disk = fixture();
        let fat = 8 * SECTOR_SIZE;
        disk.bytes[fat + 8..fat + 12].copy_from_slice(&FAT32_EOC_MIN.to_le_bytes());
        let mut volume = Fat32Volume::mount(&mut disk, 0).unwrap();
        assert_eq!(volume.next_cluster(2), Ok(None));
        assert_eq!(volume.layout.last_cluster, 189);
        assert_eq!(FAT32_RESERVED_MIN, 0x0FFF_FFF0);
        assert_eq!(disk.writes, 0);
    }
}
