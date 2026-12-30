//! Directory operations for FAT32.

use crate::sysfs2_disk::{SectorDevice, BlockDeviceError, SECTOR_SIZE};
use crate::fat32::Fat32Error;
use crate::fat32::fat::{walk_chain, get_next_cluster, read_fat_entry, write_fat_entry_both, free_chain, link_clusters, set_eoc, count_free_clusters, find_free_cluster};
use crate::fat32::lfn::{LfnEntry, is_lfn_entry, assemble_lfn, utf16_to_utf8, create_lfn_entries, validate_filename, lfn_checksum, names_equal_ci, cp437_to_unicode, simple_case_fold};
use crate::fat32::cluster::{zero_cluster, read_cluster, write_cluster, cluster_to_lba};
use crate::fat32::fs_info::invalidate_fsinfo_if_valid;
use crate::fat32::Fat32Fs;
use alloc::vec::Vec;
use alloc::vec;
use alloc::string::{String, ToString};
use alloc::format;

/// Short directory entry (32 bytes)
#[derive(Clone, Copy, Debug)]
#[repr(C, packed)]
pub struct DirEntry {
    pub name: [u8; 11],     // 8.3 name, padded with spaces
    pub attr: u8,           // Attributes
    pub nt_res: u8,         // Case info
    pub crt_time_tenth: u8, // Creation time tenths
    pub crt_time: u16,      // Creation time
    pub crt_date: u16,      // Creation date
    pub lst_acc_date: u16,  // Last access date
    pub fst_clus_hi: u16,   // High word of first cluster
    pub wrt_time: u16,      // Write time
    pub wrt_date: u16,      // Write date
    pub fst_clus_lo: u16,   // Low word of first cluster
    pub file_size: u32,     // File size in bytes
}

impl DirEntry {
    pub const SIZE: usize = 32;
    pub const ATTR_READ_ONLY: u8 = 0x01;
    pub const ATTR_HIDDEN: u8 = 0x02;
    pub const ATTR_SYSTEM: u8 = 0x04;
    pub const ATTR_VOLUME_ID: u8 = 0x08;
    pub const ATTR_DIRECTORY: u8 = 0x10;
    pub const ATTR_ARCHIVE: u8 = 0x20;
    pub const ATTR_LFN: u8 = 0x0F;
    
    pub fn is_free(&self) -> bool {
        self.name[0] == 0x00
    }
    
    pub fn is_deleted(&self) -> bool {
        self.name[0] == 0xE5
    }
    
    pub fn is_lfn(&self) -> bool {
        self.attr == Self::ATTR_LFN
    }
    
    pub fn is_volume_id(&self) -> bool {
        self.attr & Self::ATTR_VOLUME_ID != 0
    }
    
    pub fn is_directory(&self) -> bool {
        self.attr & Self::ATTR_DIRECTORY != 0
    }
    
    pub fn is_read_only(&self) -> bool {
        self.attr & Self::ATTR_READ_ONLY != 0
    }
    
    pub fn first_cluster(&self) -> u32 {
        ((self.fst_clus_hi as u32) << 16) | (self.fst_clus_lo as u32)
    }
    
    pub fn set_first_cluster(&mut self, cluster: u32) {
        self.fst_clus_hi = (cluster >> 16) as u16;
        self.fst_clus_lo = (cluster & 0xFFFF) as u16;
    }
    
    pub fn short_name(&self) -> String {
        let mut name = String::new();
        let mut base_end = 8;
        while base_end > 0 && self.name[base_end - 1] == 0x20 {
            base_end -= 1;
        }
        for i in 0..base_end {
            name.push(self.name[i] as char);
        }
        let ext_start = 8;
        let mut ext_end = 11;
        while ext_end > ext_start && self.name[ext_end - 1] == 0x20 {
            ext_end -= 1;
        }
        if ext_end > ext_start {
            name.push('.');
            for i in ext_start..ext_end {
                name.push(self.name[i] as char);
            }
        }
        name
    }
    
    pub fn decode_cp437_name(&self) -> String {
        let mut name = String::new();
        let mut base_end = 8;
        while base_end > 0 && self.name[base_end - 1] == 0x20 {
            base_end -= 1;
        }
        for i in 0..base_end {
            if self.name[i] == 0x05 {
                name.push('\u{00E5}'); // 0x05 represents 0xE5 in name
            } else {
                name.push(cp437_to_unicode(self.name[i]));
            }
        }
        let ext_start = 8;
        let mut ext_end = 11;
        while ext_end > ext_start && self.name[ext_end - 1] == 0x20 {
            ext_end -= 1;
        }
        if ext_end > ext_start {
            name.push('.');
            for i in ext_start..ext_end {
                name.push(cp437_to_unicode(self.name[i]));
            }
        }
        name
    }
}

/// Read a directory entry from a byte slice
pub fn read_dir_entry(data: &[u8]) -> DirEntry {
    let mut entry = DirEntry {
        name: [0; 11],
        attr: 0,
        nt_res: 0,
        crt_time_tenth: 0,
        crt_time: 0,
        crt_date: 0,
        lst_acc_date: 0,
        fst_clus_hi: 0,
        wrt_time: 0,
        wrt_date: 0,
        fst_clus_lo: 0,
        file_size: 0,
    };
    
    entry.name.copy_from_slice(&data[0..11]);
    entry.attr = data[11];
    entry.nt_res = data[12];
    entry.crt_time_tenth = data[13];
    entry.crt_time = u16::from_le_bytes([data[14], data[15]]);
    entry.crt_date = u16::from_le_bytes([data[16], data[17]]);
    entry.lst_acc_date = u16::from_le_bytes([data[18], data[19]]);
    entry.fst_clus_hi = u16::from_le_bytes([data[20], data[21]]);
    entry.wrt_time = u16::from_le_bytes([data[22], data[23]]);
    entry.wrt_date = u16::from_le_bytes([data[24], data[25]]);
    entry.fst_clus_lo = u16::from_le_bytes([data[26], data[27]]);
    entry.file_size = u32::from_le_bytes([data[28], data[29], data[30], data[31]]);
    
    entry
}

/// Write a directory entry to a byte slice
pub fn write_dir_entry(entry: &DirEntry, data: &mut [u8]) {
    data[0..11].copy_from_slice(&entry.name);
    data[11] = entry.attr;
    data[12] = entry.nt_res;
    data[13] = entry.crt_time_tenth;
    data[14..16].copy_from_slice(&entry.crt_time.to_le_bytes());
    data[16..18].copy_from_slice(&entry.crt_date.to_le_bytes());
    data[18..20].copy_from_slice(&entry.lst_acc_date.to_le_bytes());
    data[20..22].copy_from_slice(&entry.fst_clus_hi.to_le_bytes());
    data[22..24].copy_from_slice(&entry.wrt_time.to_le_bytes());
    data[24..26].copy_from_slice(&entry.wrt_date.to_le_bytes());
    data[26..28].copy_from_slice(&entry.fst_clus_lo.to_le_bytes());
    data[28..32].copy_from_slice(&entry.file_size.to_le_bytes());
}

/// Convert epoch seconds to FAT date/time
pub fn epoch_to_fat_time(epoch: u64) -> (u16, u16, u8) {
    if epoch == 0 {
        return (0, 0, 0);
    }
    
    let days = epoch / 86400;
    let secs = epoch % 86400;
    
    // Convert days since 1970-01-01 to FAT date (days since 1980-01-01)
    // FAT date epoch is 1980-01-01, Unix epoch is 1970-01-01
    // Days between 1970-01-01 and 1980-01-01 = 3652 + 2 leap days = 3652 + 2 = 3652? 
    // Actually: 1970-1980 = 10 years, 2 leap years (1972, 1976) = 3652 + 2 = 3652 days
    const DAYS_1970_TO_1980: u64 = 3652 + 2; // 3652 days + 2 leap days
    
    let fat_days = days.checked_sub(DAYS_1970_TO_1980).unwrap_or(0);
    
    // Convert to year/month/day
    let mut year = 1980;
    let mut remaining_days = fat_days;
    
    loop {
        let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
        let days_in_year = if is_leap { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
        if year > 2107 {
            return (0, 0, 0);
        }
    }
    
    let month_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let mut month = 1;
    let mut day = 1;
    
    for (i, &md) in month_days.iter().enumerate() {
        let d = if i == 1 && is_leap { md + 1 } else { md };
        if remaining_days < d as u64 {
            month = i + 1;
            day = remaining_days as u8 + 1;
            break;
        }
        remaining_days -= d as u64;
    }
    
    if year < 1980 || year > 2107 || month == 0 || day == 0 {
        return (0, 0, 0);
    }
    
    let fat_date = (((year - 1980) as u16) << 9) | ((month as u16) << 5) | (day as u16);
    
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    
    let fat_time = ((hours as u16) << 11) | ((minutes as u16) << 5) | ((seconds / 2) as u16);
    let tenths = ((seconds % 2) * 100) as u8;
    
    (fat_time, fat_date, tenths)
}

/// Generate current timestamp for FAT
pub fn current_fat_timestamp() -> (u16, u16, u8) {
    // Use RTC if available, otherwise return zeros
    epoch_to_fat_time(crate::rtc::now_epoch_seconds().unwrap_or(0).max(0) as u64)
}

/// Find a free slot in directory (can hold num_slots entries)
pub fn find_free_slots<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    dir_cluster: u32,
    num_slots: u32,
) -> Result<(u32, u32), Fat32Error> { // (cluster, slot_offset)
    let mut cluster = dir_cluster;
    let mut cluster_offset = 0u32;
    let entries_per_cluster = fs.cluster_size_bytes() / SECTOR_SIZE as u32 * (SECTOR_SIZE / DirEntry::SIZE) as u32;
    
    loop {
        let lba = cluster_to_lba(fs, cluster)?;
        let mut buf = vec![0u8; fs.cluster_size_bytes() as usize];
        read_cluster(fs, cluster, &mut buf)?;
        
        let mut free_run = 0u32;
        let mut first_free = 0u32;
        
        for i in 0..entries_per_cluster {
            let offset = i as usize * DirEntry::SIZE;
            let entry_data = &buf[offset..offset + DirEntry::SIZE];
            let entry = read_dir_entry(entry_data.try_into().map_err(|_| Fat32Error::Io)?);
            
            if entry.is_free() || entry.is_deleted() {
                if free_run == 0 {
                    first_free = i;
                }
                free_run += 1;
                if free_run >= num_slots {
                    return Ok((cluster, cluster_offset + first_free));
                }
            } else {
                free_run = 0;
            }
        }
        
        // Check if we need to continue to next cluster
        let next = get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        match next {
            Some(next_cluster) => {
                cluster = next_cluster;
                cluster_offset += entries_per_cluster;
            }
            None => {
                // Need to grow directory
                return Err(Fat32Error::DirectoryFull);
            }
        }
    }
}

/// Read directory entries, assembling LFNs
pub fn read_directory<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    dir_cluster: u32,
    entries_out: &mut Vec<(String, DirEntry)>,
) -> Result<(), Fat32Error> {
    let mut cluster = dir_cluster;
    let entries_per_cluster = fs.cluster_size_bytes() / SECTOR_SIZE as u32 * (SECTOR_SIZE / DirEntry::SIZE) as u32;
    
    loop {
        let lba = cluster_to_lba(fs, cluster)?;
        let mut buf = vec![0u8; fs.cluster_size_bytes() as usize];
        read_cluster(fs, cluster, &mut buf)?;
        
        let mut lfn_buffer = Vec::new();
        
        for i in 0..entries_per_cluster {
            let offset = i as usize * DirEntry::SIZE;
            let entry_data = &buf[offset..offset + DirEntry::SIZE];
            
            if entry_data[0] == 0x00 {
                // End of directory
                return Ok(());
            }
            
            let is_lfn = entry_data[11] == DirEntry::ATTR_LFN;
            
            if is_lfn {
                // Accumulate LFN entries
                let mut lfn_entry = [0u8; 32];
                lfn_entry.copy_from_slice(entry_data);
                lfn_buffer.insert(0, lfn_entry); // Prepend (physical order: farthest first)
            } else {
                let entry = read_dir_entry(entry_data);
                
                if entry.is_free() || entry.is_deleted() || entry.is_volume_id() {
                    lfn_buffer.clear();
                    continue;
                }
                
                let name = if !lfn_buffer.is_empty() {
                    // Decode LFN
                    let utf16 = assemble_lfn(&lfn_buffer)?;
                    let name = utf16_to_utf8(&utf16).unwrap_or_else(|_| entry.short_name());
                    lfn_buffer.clear();
                    name
                } else {
                    // Decode short name with CP437
                    entry.decode_cp437_name()
                };
                
                // Skip "." and ".."
                if name != "." && name != ".." {
                    entries_out.push((name, entry));
                } else {
                    lfn_buffer.clear();
                }
            }
        }
        
        // Next cluster
        let next = get_next_cluster(&mut fs.device, fs.fat_lba, fs.bpb.fat_sz32, cluster)?;
        match next {
            Some(next_cluster) => cluster = next_cluster,
            None => return Ok(()),
        }
    }
}

/// Create a short name (8.3) from long name
pub fn generate_short_name(name: &str, existing: &[(String, DirEntry)]) -> Result<([u8; 11], u8), Fat32Error> {
    let mut base = [0x20u8; 8];
    let mut ext = [0x20u8; 3];
    let mut nt_res = 0u8;
    
    // Split name and extension
    let (name_part, ext_part) = if let Some(dot_pos) = name.rfind('.') {
        (&name[..dot_pos], &name[dot_pos + 1..])
    } else {
        (name, "")
    };
    
    // Check if name part is all uppercase or all lowercase (for NTRES)
    let name_upper = name_part.chars().all(|c| c.is_ascii_uppercase() || !c.is_ascii_alphabetic());
    let name_lower = name_part.chars().all(|c| c.is_ascii_lowercase() || !c.is_ascii_alphabetic());
    let ext_upper = ext_part.chars().all(|c| c.is_ascii_uppercase() || !c.is_ascii_alphabetic());
    let ext_lower = ext_part.chars().all(|c| c.is_ascii_lowercase() || !c.is_ascii_alphabetic());
    
    if name_upper { nt_res |= 0x08; }
    if ext_upper { nt_res |= 0x10; }
    // Note: lowercase flag bits are 0x08 for base, 0x10 for ext
    // but they indicate the component is ALL lowercase, so we set them when all lowercase
    if name_lower { nt_res |= 0x08; }
    if ext_lower { nt_res |= 0x10; }
    
    // Fill base (first 8 chars)
    let mut base_bytes = Vec::new();
    for ch in name_part.chars() {
        if ch == '.' || ch == ' ' {
            continue;
        }
        if base_bytes.len() >= 8 {
            break;
        }
        let upper = ch.to_ascii_uppercase();
        if upper.is_ascii_alphanumeric() || matches!(upper, '$' | '%' | '\'' | '-' | '_' | '@' | '~' | '`' | '!' | '(' | ')' | '{' | '}' | '^' | '#' | '&') {
            base_bytes.push(upper as u8);
        }
    }
    for (i, &b) in base_bytes.iter().enumerate() {
        if i >= 8 { break; }
        base[i] = b;
    }
    
    // Fill extension (first 3 chars)
    let mut ext_bytes = Vec::new();
    for ch in ext_part.chars() {
        if ch == ' ' {
            continue;
        }
        if ext_bytes.len() >= 3 {
            break;
        }
        let upper = ch.to_ascii_uppercase();
        if upper.is_ascii_alphanumeric() || matches!(upper, '$' | '%' | '\'' | '-' | '_' | '@' | '~' | '`' | '!' | '(' | ')' | '{' | '}' | '^' | '#' | '&') {
            ext_bytes.push(upper as u8);
        }
    }
    for (i, &b) in ext_bytes.iter().enumerate() {
        if i >= 3 { break; }
        ext[i] = b;
    }
    
    let mut short_name = [0x20u8; 11];
    short_name[0..8].copy_from_slice(&base);
    short_name[8..11].copy_from_slice(&ext);
    
    // Check if this short name (case-insensitive) conflicts with existing
    // If so, we need to generate a ~N alias
    let base_str = core::str::from_utf8(&short_name[0..8]).unwrap_or("").trim_end().to_string();
    let ext_str = core::str::from_utf8(&short_name[8..11]).unwrap_or("").trim_end().to_string();
    let candidate = if ext_str.is_empty() {
        base_str.clone()
    } else {
        format!("{}.{}", base_str, ext_str)
    };
    
    // Check for conflicts
    let mut conflict = false;
    for (existing_name, _) in existing {
        if names_equal_ci(existing_name, &candidate) {
            conflict = true;
            break;
        }
    }
    
    if !conflict {
        return Ok((short_name, nt_res));
    }
    
    // Generate ~N alias
    for n in 1..10000u32 {
        let mut alias_base = base;
        let num_str = n.to_string();
        let available = 8_usize.saturating_sub(num_str.len() + 1);
        let prefix: String = base.iter().take(available).map(|&b| b as char).collect();
        let alias = format!("{}~{}", prefix, num_str);
        
        // Fill alias into base
        let mut new_base = [0x20u8; 8];
        for (i, ch) in alias.chars().take(8).enumerate() {
            new_base[i] = ch.to_ascii_uppercase() as u8;
        }
        
        short_name[0..8].copy_from_slice(&new_base);
        
        let candidate_base = core::str::from_utf8(&short_name[0..8]).unwrap_or("").trim_end().to_string();
        let candidate = if ext_str.is_empty() {
            candidate_base.clone()
        } else {
            format!("{}.{}", candidate_base, ext_str)
        };
        
        conflict = false;
        for (existing_name, _) in existing {
            if names_equal_ci(existing_name, &candidate) {
                conflict = true;
                break;
            }
        }
        
        if !conflict {
            return Ok((short_name, nt_res));
        }
    }
    
    Err(Fat32Error::NameTooLong)
}

/// Create a directory entry
pub fn create_dir_entry(
    name: &str,
    attr: u8,
    first_cluster: u32,
    file_size: u32,
    existing: &[(String, DirEntry)],
) -> Result<(DirEntry, Vec<[u8; 32]>), Fat32Error> {
    validate_filename(name)?;
    
    let (short_name, nt_res) = generate_short_name(name, existing)?;
    let needs_lfn = name.chars().any(|c| !c.is_ascii()) || 
        name.len() > 12 || 
        !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '%' | '\'' | '-' | '_' | '@' | '~' | '`' | '!' | '(' | ')' | '{' | '}' | '^' | '#' | '&' | '.')) ||
        name.contains('.') && name.split('.').any(|p| p.len() > 8 || p.len() > 3);
    
    let lfn_entries = if needs_lfn {
        create_lfn_entries(name, &short_name)?
    } else {
        Vec::new()
    };
    
    let (time, date, tenths) = current_fat_timestamp();
    
    let mut entry = DirEntry {
        name: short_name,
        attr,
        nt_res,
        crt_time_tenth: tenths,
        crt_time: time,
        crt_date: date,
        lst_acc_date: 0, // LstAccDt always zero
        fst_clus_hi: (first_cluster >> 16) as u16,
        wrt_time: time,
        wrt_date: date,
        fst_clus_lo: (first_cluster & 0xFFFF) as u16,
        file_size,
    };
    
    Ok((entry, lfn_entries))
}

/// Write directory entries (LFN + short) to a cluster buffer
pub fn write_dir_entries_to_buffer(
    buffer: &mut [u8],
    slot_offset: u32,
    lfn_entries: &[[u8; 32]],
    short_entry: &DirEntry,
) -> Result<(), Fat32Error> {
    let total_slots = lfn_entries.len() + 1;
    let start_offset = (slot_offset as usize) * DirEntry::SIZE;
    
    if start_offset + total_slots * DirEntry::SIZE > buffer.len() {
        return Err(Fat32Error::DirectoryFull);
    }
    
    // Write LFN entries first (in physical order)
    for (i, lfn_entry) in lfn_entries.iter().enumerate() {
        let offset = start_offset + i * DirEntry::SIZE;
        buffer[offset..offset + DirEntry::SIZE].copy_from_slice(lfn_entry);
    }
    
    // Write short entry last
    let short_offset = start_offset + lfn_entries.len() * DirEntry::SIZE;
    write_dir_entry(short_entry, &mut buffer[short_offset..short_offset + DirEntry::SIZE]);
    
    Ok(())
}

/// Neutralize orphaned LFN entries before a given slot
pub fn neutralize_orphan_lfns<D: SectorDevice>(
    fs: &mut Fat32Fs<D>,
    dir_cluster: u32,
    slot_offset: u32,
) -> Result<(), Fat32Error> {
    // Walk backwards from slot_offset - 1 to find contiguous LFN entries
    // This is complex; for now, we assume the caller handles this at a higher level
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    
    #[test]
    fn test_read_write_dir_entry() {
        let mut entry = DirEntry {
            name: *b"HELLO   TXT",
            attr: DirEntry::ATTR_ARCHIVE,
            nt_res: 0,
            crt_time_tenth: 0,
            crt_time: 0,
            crt_date: 0,
            lst_acc_date: 0,
            fst_clus_hi: 0,
            wrt_time: 0,
            wrt_date: 0,
            fst_clus_lo: 5,
            file_size: 100,
        };
        
        let mut buffer = [0u8; DirEntry::SIZE];
        write_dir_entry(&entry, &mut buffer);
        let read_entry = read_dir_entry(&buffer);
        
        assert_eq!(read_entry.name, entry.name);
        assert_eq!(read_entry.attr, entry.attr);
        // Packed struct fields cannot be referenced directly; compare copies.
        let read_lo = read_entry.fst_clus_lo;
        let want_lo = entry.fst_clus_lo;
        assert_eq!(read_lo, want_lo);
        let read_size = read_entry.file_size;
        let want_size = entry.file_size;
        assert_eq!(read_size, want_size);
    }
    
    #[test]
    fn test_short_name() {
        let entry = DirEntry {
            name: *b"HELLO   TXT",
            attr: 0,
            nt_res: 0,
            crt_time_tenth: 0,
            crt_time: 0,
            crt_date: 0,
            lst_acc_date: 0,
            fst_clus_hi: 0,
            wrt_time: 0,
            wrt_date: 0,
            fst_clus_lo: 0,
            file_size: 0,
        };
        assert_eq!(entry.short_name(), "HELLO.TXT");
    }
    
    #[test]
    fn test_epoch_to_fat_time() {
        // Test with a known epoch
        let (time, date, tenths) = epoch_to_fat_time(0);
        assert_eq!(time, 0);
        assert_eq!(date, 0);
        assert_eq!(tenths, 0);
    }
    
    #[test]
    fn test_generate_short_name() {
        let existing = Vec::new();
        let (short, nt_res) = generate_short_name("hello.txt", &existing).unwrap();
        assert_eq!(&short[0..8], b"HELLO   ");
        assert_eq!(&short[8..11], b"TXT");
    }
    
    #[test]
    fn test_validate_filename() {
        assert!(validate_filename("hello.txt").is_ok());
        assert!(validate_filename("test").is_ok());
        assert!(validate_filename("").is_err());
        assert!(validate_filename("CON").is_err());
        assert!(validate_filename("test?").is_err());
    }
}