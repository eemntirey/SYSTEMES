//! Read-only FAT32 root for the kernel VFS (Phase E scope).
//!
//! The root validates the volume geometry through [`read_and_validate_bpb`],
//! caches the FAT table in memory at mount time, and reads file data on demand
//! through an installed sector-read callback. On-disk metadata is never
//! trusted: every cluster number, chain link and directory slot is
//! bounds-checked before use, and chain walks are step-bounded so a corrupted
//! FAT cannot loop. Persistent mutations are Phase F: they stay unimplemented
//! until the FAT write path is wired through the root block device.

use crate::fat32::bpb::read_and_validate_bpb;
use crate::fat32::dir::{DirEntry, read_dir_entry};
use crate::fat32::fat::{
    FAT_BAD_CLUSTER, FAT_EOC_MIN, FAT_ENTRY_MASK, FAT_FREE, FAT_RESERVED_END, FAT_RESERVED_START,
};
use crate::fat32::lfn::{lfn_checksum, lfn_entry_to_utf16, names_equal_ci, utf16_to_utf8};
use crate::fat32::Fat32Error;
use crate::sysfs2_disk::{SectorDevice, SECTOR_SIZE};
use crate::vfs::VfsError;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Maximum FAT cache accepted at mount time (512 KiB). Bounds the heap cost of
/// a hostile or oversized volume before the kernel heap is committed.
const MAX_FAT_CACHE_BYTES: usize = 512 * 1024;
/// Maximum LFN entries accepted for one long name (FAT32 spec limit).
const MAX_LFN_ENTRIES: usize = 20;

/// Sector-read callback installed by the root filesystem layer once the root
/// block device is published.
pub type Fat32SectorRead = fn(lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), ()>;

/// A resolved FAT32 file or directory.
#[derive(Clone, Copy, Debug)]
pub struct Fat32Entry {
    pub first_cluster: u32,
    pub size: u64,
    pub is_directory: bool,
}

/// Validated, read-only FAT32 volume: geometry, cached FAT and a reader hook.
pub struct Fat32Root {
    data_start_lba: u64,
    cluster_count: u32,
    sec_per_clus: u32,
    cluster_size: u32,
    root_clus: u32,
    fat: Vec<u32>,
    read_sector: Option<Fat32SectorRead>,
}

impl Fat32Root {
    /// Validate the volume geometry from `device` and cache the FAT table.
    ///
    /// The caller keeps ownership of the device; only the boot sector and the
    /// FAT sectors are read here. Data reads require [`Fat32Root::attach_reader`].
    pub fn mount<D: SectorDevice>(
        device: &mut D,
        start_lba: u64,
    ) -> Result<Self, Fat32Error> {
        let bpb = read_and_validate_bpb(device, start_lba)?;
        if &bpb.fs_type != b"FAT32   " {
            return Err(Fat32Error::UnsupportedGeometry);
        }
        let fat_lba = start_lba
            .checked_add(bpb.rsvd_sec_cnt as u64)
            .ok_or(Fat32Error::InvalidGeometry)?;
        let data_start_lba = fat_lba
            .checked_add(bpb.num_fats as u64 * bpb.fat_sz32 as u64)
            .ok_or(Fat32Error::InvalidGeometry)?;
        let cluster_count = bpb.cluster_count();
        if cluster_count == 0 {
            return Err(Fat32Error::InvalidGeometry);
        }
        let root_clus = bpb.root_clus;
        if root_clus < 2 || root_clus > cluster_count + 1 {
            return Err(Fat32Error::InvalidGeometry);
        }
        let fat_bytes = (bpb.fat_sz32 as usize)
            .checked_mul(SECTOR_SIZE)
            .ok_or(Fat32Error::InvalidGeometry)?;
        if fat_bytes > MAX_FAT_CACHE_BYTES {
            return Err(Fat32Error::VolumeTooLarge);
        }
        let fat_entries = fat_bytes / 4;
        if fat_entries < cluster_count as usize + 2 {
            return Err(Fat32Error::InvalidGeometry);
        }

        // Cache FAT#0; the volume is mounted read-only so FAT#1 is not needed.
        let mut fat = vec![0u32; fat_entries];
        let mut sector = [0u8; SECTOR_SIZE];
        let entries_per_sector = SECTOR_SIZE / 4;
        for index in 0..bpb.fat_sz32 {
            device
                .read_sector(fat_lba + index as u64, &mut sector)
                .map_err(Fat32Error::Block)?;
            for slot in 0..entries_per_sector {
                let offset = index as usize * entries_per_sector + slot;
                if offset >= fat_entries {
                    break;
                }
                fat[offset] = u32::from_le_bytes(
                    sector[slot * 4..slot * 4 + 4]
                        .try_into()
                        .map_err(|_| Fat32Error::Io)?,
                );
            }
        }

        Ok(Self {
            data_start_lba,
            cluster_count,
            sec_per_clus: bpb.sec_per_clus as u32,
            cluster_size: bpb.cluster_size_bytes(),
            root_clus,
            fat,
            read_sector: None,
        })
    }

    /// Install the sector-read callback used for all data reads after mount.
    pub fn attach_reader(&mut self, reader: Fat32SectorRead) {
        self.read_sector = Some(reader);
    }

    /// The volume's root directory entry.
    pub fn root_entry(&self) -> Fat32Entry {
        Fat32Entry {
            first_cluster: self.root_clus,
            size: 0,
            is_directory: true,
        }
    }

    /// Total number of data clusters reported by the boot sector.
    pub fn cluster_count(&self) -> u32 {
        self.cluster_count
    }

    /// Resolve an absolute path to a file or directory entry.
    ///
    /// `..` is rejected: the kernel shell normalizes paths before opening, and
    /// tracking parents would require storing directory back-references.
    pub fn resolve(&self, path: &str) -> Result<Fat32Entry, VfsError> {
        if path.is_empty() || !path.starts_with('/') {
            return Err(VfsError::InvalidPath);
        }
        if path == "/" {
            return Ok(self.root_entry());
        }
        let mut current = self.root_entry();
        for component in path.split('/').filter(|component| !component.is_empty()) {
            if component == "." {
                continue;
            }
            if component == ".." || component.len() > 255 {
                return Err(VfsError::InvalidPath);
            }
            if !current.is_directory {
                return Err(VfsError::NotADirectory);
            }
            current = self.find_child(&current, component)?;
        }
        Ok(current)
    }

    /// Read file bytes at `offset`, returning the number of bytes copied.
    pub fn read_file_at(
        &self,
        entry: &Fat32Entry,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, VfsError> {
        if entry.is_directory {
            return Err(VfsError::IsDirectory);
        }
        if entry.size == 0 {
            return if entry.first_cluster == 0 {
                Ok(0)
            } else {
                Err(VfsError::IoError)
            };
        }
        if entry.first_cluster < 2 {
            return Err(VfsError::IoError);
        }
        if offset >= entry.size {
            return Ok(0);
        }
        let to_read = core::cmp::min(buf.len() as u64, entry.size - offset) as usize;
        if to_read == 0 {
            return Ok(0);
        }
        let cluster_size = self.cluster_size as u64;
        let skip = (offset / cluster_size) as u32;
        let max_steps = self.max_chain_steps();
        let mut steps = 0usize;
        let mut cluster = entry.first_cluster;
        for _ in 0..skip {
            if steps >= max_steps {
                return Err(VfsError::IoError);
            }
            steps += 1;
            cluster = self
                .next_cluster(cluster)?
                .ok_or(VfsError::IoError)?;
        }
        let mut cluster_buf = vec![0u8; self.cluster_size as usize];
        let mut out = 0usize;
        let mut cluster_offset = (offset % cluster_size) as usize;
        while out < to_read {
            if steps >= max_steps {
                return Err(VfsError::IoError);
            }
            steps += 1;
            self.read_cluster(cluster, &mut cluster_buf)?;
            let available = self.cluster_size as usize - cluster_offset;
            let take = core::cmp::min(available, to_read - out);
            buf[out..out + take].copy_from_slice(
                &cluster_buf[cluster_offset..cluster_offset + take],
            );
            out += take;
            if out >= to_read {
                break;
            }
            cluster_offset = 0;
            cluster = self
                .next_cluster(cluster)?
                .ok_or(VfsError::IoError)?;
        }
        Ok(out)
    }

    /// List the names of a directory's entries (LFN when present, else 8.3).
    pub fn list_dir_names(&self, entry: &Fat32Entry) -> Result<Vec<String>, VfsError> {
        let mut names = Vec::new();
        for (name, _) in self.list_dir_entries(entry)? {
            names.push(name);
        }
        Ok(names)
    }

    fn find_child(&self, dir: &Fat32Entry, name: &str) -> Result<Fat32Entry, VfsError> {
        for (child_name, child) in self.list_dir_entries(dir)? {
            if names_equal_ci(&child_name, name) {
                return Ok(child);
            }
        }
        Err(VfsError::NotFound)
    }

    fn list_dir_entries(&self, dir: &Fat32Entry) -> Result<Vec<(String, Fat32Entry)>, VfsError> {
        if !dir.is_directory {
            return Err(VfsError::NotADirectory);
        }
        if dir.first_cluster < 2 {
            return Err(VfsError::IoError);
        }
        let mut entries = Vec::new();
        let mut lfn: Vec<[u8; DirEntry::SIZE]> = Vec::new();
        let mut cluster = dir.first_cluster;
        let mut steps = 0usize;
        let max_steps = self.max_chain_steps();
        let mut cluster_buf = vec![0u8; self.cluster_size as usize];
        loop {
            if steps >= max_steps {
                return Err(VfsError::IoError);
            }
            steps += 1;
            self.read_cluster(cluster, &mut cluster_buf)?;
            for slot in 0..(self.cluster_size as usize / DirEntry::SIZE) {
                let offset = slot * DirEntry::SIZE;
                let raw: [u8; DirEntry::SIZE] = cluster_buf[offset..offset + DirEntry::SIZE]
                    .try_into()
                    .map_err(|_| VfsError::IoError)?;
                if raw[0] == 0x00 {
                    return Ok(entries); // end of directory
                }
                if raw[0] == 0xE5 {
                    // A deleted slot breaks any pending LFN sequence.
                    lfn.clear();
                    continue;
                }
                let entry = read_dir_entry(&raw);
                if entry.is_lfn() {
                    lfn.push(raw);
                    if lfn.len() > MAX_LFN_ENTRIES {
                        lfn.clear();
                    }
                    continue;
                }
                let name = match decode_name(&raw, &lfn) {
                    Some(name) => name,
                    None => entry.decode_cp437_name(),
                };
                lfn.clear();
                if entry.is_volume_id() || name.is_empty() || name == "." || name == ".." {
                    continue;
                }
                entries.push((
                    name,
                    Fat32Entry {
                        first_cluster: entry.first_cluster(),
                        size: entry.file_size as u64,
                        is_directory: entry.is_directory(),
                    },
                ));
            }
            match self.next_cluster(cluster)? {
                Some(next) => cluster = next,
                None => break,
            }
        }
        Ok(entries)
    }

    fn reader(&self) -> Result<Fat32SectorRead, VfsError> {
        self.read_sector.ok_or(VfsError::NotMounted)
    }

    fn max_chain_steps(&self) -> usize {
        self.cluster_count as usize + 2
    }

    fn cluster_lba(&self, cluster: u32) -> Result<u64, VfsError> {
        if cluster < 2 || cluster > self.cluster_count + 1 {
            // Corrupt on-disk metadata: never index or read outside the volume.
            return Err(VfsError::IoError);
        }
        let offset = (cluster as u64 - 2)
            .checked_mul(self.sec_per_clus as u64)
            .ok_or(VfsError::IoError)?;
        self.data_start_lba
            .checked_add(offset)
            .ok_or(VfsError::IoError)
    }

    fn next_cluster(&self, cluster: u32) -> Result<Option<u32>, VfsError> {
        let entry = *self
            .fat
            .get(cluster as usize)
            .ok_or(VfsError::IoError)?;
        let masked = entry & FAT_ENTRY_MASK;
        if masked == FAT_FREE
            || masked == FAT_BAD_CLUSTER
            || (FAT_RESERVED_START..=FAT_RESERVED_END).contains(&masked)
        {
            return Err(VfsError::IoError);
        }
        if masked >= FAT_EOC_MIN {
            return Ok(None);
        }
        if masked < 2 || masked > self.cluster_count + 1 {
            return Err(VfsError::IoError);
        }
        Ok(Some(masked))
    }

    fn read_cluster(&self, cluster: u32, buf: &mut [u8]) -> Result<(), VfsError> {
        let lba = self.cluster_lba(cluster)?;
        let reader = self.reader()?;
        if buf.len() != self.cluster_size as usize {
            return Err(VfsError::IoError);
        }
        for index in 0..self.sec_per_clus {
            let offset = index as usize * SECTOR_SIZE;
            let mut sector = [0u8; SECTOR_SIZE];
            sector.copy_from_slice(&buf[offset..offset + SECTOR_SIZE]);
            reader(lba + index as u64, &mut sector).map_err(|_| VfsError::IoError)?;
            buf[offset..offset + SECTOR_SIZE].copy_from_slice(&sector);
        }
        Ok(())
    }
}

/// Decode a directory entry's name: the assembled LFN when a valid sequence
/// precedes the short entry, otherwise the CP437-decoded 8.3 name.
fn decode_name(short_raw: &[u8; DirEntry::SIZE], lfn: &[[u8; DirEntry::SIZE]]) -> Option<String> {
    let short = read_dir_entry(short_raw);
    if lfn.is_empty() {
        let name = short.decode_cp437_name();
        return if name.is_empty() { None } else { Some(name) };
    }
    let count = lfn.len();
    if count > MAX_LFN_ENTRIES {
        return None;
    }
    // Every LFN entry in the sequence carries the short name's checksum.
    let checksum = lfn_checksum(&short.name);
    let mut units: Vec<u16> = Vec::new();
    // LFN entries are stored newest-first; reverse to logical order and verify
    // the sequence numbers while assembling.
    for (index, lfn_entry) in lfn.iter().rev().enumerate() {
        if lfn_entry[13] != checksum {
            return None;
        }
        let expected_ord = if index == count - 1 {
            0x40 | (count as u8)
        } else {
            (index + 1) as u8
        };
        if lfn_entry[0] != expected_ord {
            return None;
        }
        let chars = lfn_entry_to_utf16(lfn_entry).ok()?;
        units.extend_from_slice(&chars);
    }
    let mut name_units: Vec<u16> = Vec::new();
    for &unit in &units {
        if unit == 0x0000 || unit == 0xFFFF {
            break;
        }
        name_units.push(unit);
    }
    let name = utf16_to_utf8(&name_units).ok()?;
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use crate::sync::SpinLock;
    use crate::sysfs2_disk::BlockDeviceError;
    use crate::vfs::Vfs;

    const BS: usize = 512;
    const RESERVED: u32 = 32;
    const FS_INFO: u16 = 1;
    const BK_BOOT: u16 = 6;
    /// File size of HELLO.ELF in the test volume: spans two clusters.
    const HELLO_SIZE: u32 = 600;

    struct MemoryDisk {
        sectors: Vec<u8>,
    }

    impl SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 {
            (self.sectors.len() / BS) as u64
        }
        fn read_sector(&mut self, lba: u64, sector: &mut [u8; BS]) -> Result<(), BlockDeviceError> {
            let start = lba as usize * BS;
            let end = start + BS;
            if end > self.sectors.len() {
                return Err(BlockDeviceError::OutOfRange);
            }
            sector.copy_from_slice(&self.sectors[start..end]);
            Ok(())
        }
        fn write_sector(&mut self, _lba: u64, _sector: &[u8; BS]) -> Result<(), BlockDeviceError> {
            Err(BlockDeviceError::FlushUnsupported)
        }
        fn flush(&mut self) -> Result<(), BlockDeviceError> {
            Ok(())
        }
    }

    /// Deterministic file content pattern for the multi-cluster test file.
    fn pattern_byte(index: usize) -> u8 {
        (index % 251) as u8
    }

    /// Build a small valid FAT32 volume in memory: 64 clusters of 512 bytes,
    /// root directory in cluster 2, one multi-cluster file and one subdirectory.
    fn build_test_volume() -> Vec<u8> {
        let cluster_count: u32 = 64;
        let fat_sz = ((cluster_count + 2) as usize * 4 + BS - 1) / BS; // 1 sector
        let data_start = (RESERVED + 2 * fat_sz as u32) as usize;
        let total = data_start + cluster_count as usize;
        let mut sectors = vec![0u8; total * BS];

        // Boot sector.
        sectors[0] = 0xEB;
        sectors[1] = 0x3C;
        sectors[2] = 0x90;
        sectors[11..13].copy_from_slice(&(BS as u16).to_le_bytes());
        sectors[13] = 1; // sectors per cluster
        sectors[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
        sectors[16] = 2; // number of FATs
        sectors[17..19].copy_from_slice(&0u16.to_le_bytes()); // root ent count
        sectors[19..21].copy_from_slice(&0u16.to_le_bytes()); // tot sec16
        sectors[21] = 0xF8; // media
        sectors[22..24].copy_from_slice(&0u16.to_le_bytes()); // fat sz16
        sectors[32..36].copy_from_slice(&(total as u32).to_le_bytes());
        sectors[36..40].copy_from_slice(&(fat_sz as u32).to_le_bytes());
        sectors[40..42].copy_from_slice(&0u16.to_le_bytes()); // ext flags
        sectors[42..44].copy_from_slice(&0u16.to_le_bytes()); // fs ver
        sectors[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster
        sectors[48..50].copy_from_slice(&FS_INFO.to_le_bytes());
        sectors[50..52].copy_from_slice(&BK_BOOT.to_le_bytes());
        sectors[64] = 0x80;
        sectors[66] = 0x29;
        sectors[67..71].copy_from_slice(&0x5958_2331u32.to_le_bytes());
        sectors[71..82].copy_from_slice(b"TESTVOL    ");
        sectors[82..90].copy_from_slice(b"FAT32   ");
        sectors[510] = 0x55;
        sectors[511] = 0xAA;
        // Backup boot sector at BK_BOOT must mirror the critical BPB fields.
        let backup = 6 * BS;
        let mut boot_copy = [0u8; BS];
        boot_copy.copy_from_slice(&sectors[0..BS]);
        sectors[backup..backup + BS].copy_from_slice(&boot_copy);

        // FAT#0 and FAT#1: reserved entries 0/1; HELLO.ELF spans clusters 3->4.
        let fat0 = RESERVED as usize;
        let fat1 = fat0 + fat_sz;
        for fat_base in [fat0, fat1] {
            write_fat(&mut sectors, fat_base, 0, 0x0FFF_FFF8 | (0xF8 << 24));
            write_fat(&mut sectors, fat_base, 1, 0x0FFF_FFFF);
            write_fat(&mut sectors, fat_base, 3, 4);
            write_fat(&mut sectors, fat_base, 4, 0x0FFF_FFF8);
            write_fat(&mut sectors, fat_base, 5, 0x0FFF_FFF8); // TESTDIR directory
            write_fat(&mut sectors, fat_base, 6, 0x0FFF_FFF8); // INNER.TXT data
        }

        // Root directory (cluster 2, sector data_start):
        // ".", "..", HELLO.ELF (cluster 3), TESTDIR (cluster 5).
        let root = data_start * BS;
        write_dir_entry(&mut sectors, root, &dot_entry(2));
        write_dir_entry(&mut sectors, root + 32, &dotdot_entry(0));
        write_dir_entry(&mut sectors, root + 64, &file_entry(b"HELLO   ELF", 3, HELLO_SIZE));
        write_dir_entry(&mut sectors, root + 96, &dir_entry(b"TESTDIR    ", 5));
        // Subdirectory content (cluster 5, sector data_start + 3): "." , "..", INNER.TXT.
        let sub = (data_start + 3) * BS;
        write_dir_entry(&mut sectors, sub, &dot_entry(5));
        write_dir_entry(&mut sectors, sub + 32, &dotdot_entry(2));
        write_dir_entry(&mut sectors, sub + 64, &file_entry(b"INNER   TXT", 6, 5));

        // HELLO.ELF data: clusters 3 (bytes 0..512) and 4 (bytes 512..600).
        let cluster3 = (data_start + 1) * BS;
        for index in 0..HELLO_SIZE as usize {
            let sector = if index < BS { cluster3 + index } else { cluster3 + BS + (index - BS) };
            sectors[sector] = pattern_byte(index);
        }
        // INNER.TXT data: cluster 6 (sector data_start + 4).
        let cluster6 = (data_start + 4) * BS;
        sectors[cluster6..cluster6 + 5].copy_from_slice(b"inner");
        sectors
    }

    fn write_fat(sectors: &mut [u8], fat_base: usize, entry: u32, value: u32) {
        let offset = (fat_base + (entry as usize) / 128) * BS + (entry as usize % 128) * 4;
        sectors[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn dot_entry(cluster: u32) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[0..11].copy_from_slice(b".          ");
        entry[11] = DirEntry::ATTR_DIRECTORY;
        entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry
    }

    fn dotdot_entry(cluster: u32) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[0..11].copy_from_slice(b"..         ");
        entry[11] = DirEntry::ATTR_DIRECTORY;
        entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry
    }

    fn file_entry(name: &[u8; 11], cluster: u32, size: u32) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[0..11].copy_from_slice(name);
        entry[11] = DirEntry::ATTR_ARCHIVE;
        entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&size.to_le_bytes());
        entry
    }

    fn dir_entry(name: &[u8; 11], cluster: u32) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[0..11].copy_from_slice(name);
        entry[11] = DirEntry::ATTR_DIRECTORY;
        entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry
    }

    fn write_dir_entry(sectors: &mut [u8], offset: usize, entry: &[u8; 32]) {
        sectors[offset..offset + 32].copy_from_slice(entry);
    }

    // The reader callback reads from a process-wide static volume, so every
    // test in this module must run against one volume at a time.
    static TEST_SERIES: SpinLock<u8> = SpinLock::new(0);
    static TEST_VOLUME: SpinLock<Option<Vec<u8>>> = SpinLock::new(None);

    fn test_read_sector(lba: u64, sector: &mut [u8; BS]) -> Result<(), ()> {
        let mut guard = TEST_VOLUME.lock();
        let volume = guard.as_mut().ok_or(())?;
        let start = lba as usize * BS;
        let end = start + BS;
        if end > volume.len() {
            return Err(());
        }
        sector.copy_from_slice(&volume[start..end]);
        Ok(())
    }

    fn install_test_volume(sectors: Vec<u8>) -> Fat32Root {
        let mut volume = TEST_VOLUME.lock();
        *volume = Some(sectors.clone());
        drop(volume);
        let mut disk = MemoryDisk { sectors };
        let mut root = Fat32Root::mount(&mut disk, 0).expect("test volume mounts");
        root.attach_reader(test_read_sector);
        root
    }

    #[test]
    fn mounts_a_valid_volume_and_resolves_paths() {
        let _series = TEST_SERIES.lock();
        let root = install_test_volume(build_test_volume());
        assert_eq!(root.cluster_count(), 64);

        let hello = root.resolve("/HELLO.ELF").expect("root file resolves");
        assert!(!hello.is_directory);
        assert_eq!(hello.first_cluster, 3);
        assert_eq!(hello.size, HELLO_SIZE as u64);

        // FAT name matching is case-insensitive.
        assert!(root.resolve("/hello.elf").is_ok());
        let testdir = root.resolve("/TESTDIR").expect("directory resolves");
        assert!(testdir.is_directory);
        let inner = root
            .resolve("/TESTDIR/INNER.TXT")
            .expect("nested file resolves");
        assert_eq!(inner.size, 5);

        assert!(root.resolve("/").unwrap().is_directory);
        assert!(root.resolve("/missing.elf").is_err());
        assert!(root.resolve("relative").is_err());
        assert!(root.resolve("/..").is_err());
        // Resolving through a file is not a directory traversal.
        assert!(root.resolve("/HELLO.ELF/x").is_err());
    }

    #[test]
    fn reads_file_content_across_offsets_and_cluster_boundaries() {
        let _series = TEST_SERIES.lock();
        let root = install_test_volume(build_test_volume());
        let hello = root.resolve("/hello.elf").unwrap();

        let mut buf = [0u8; 64];
        assert_eq!(root.read_file_at(&hello, 0, &mut buf).unwrap(), 64);
        for (index, byte) in buf.iter().enumerate() {
            assert_eq!(*byte, pattern_byte(index));
        }

        // A read spanning the cluster 3 -> cluster 4 boundary (500..564).
        assert_eq!(root.read_file_at(&hello, 500, &mut buf).unwrap(), 64);
        for (index, byte) in buf.iter().enumerate() {
            assert_eq!(*byte, pattern_byte(500 + index));
        }

        // Offsets at or past EOF read nothing; short reads clamp to the size.
        assert_eq!(root.read_file_at(&hello, HELLO_SIZE as u64, &mut buf).unwrap(), 0);
        assert_eq!(root.read_file_at(&hello, 10_000, &mut buf).unwrap(), 0);
        assert_eq!(root.read_file_at(&hello, 590, &mut buf).unwrap(), 10);

        // Reading a directory through the file path is rejected.
        let dir = root.root_entry();
        assert!(root.read_file_at(&dir, 0, &mut buf).is_err());
    }

    #[test]
    fn vfs_reads_empty_file_as_eof_and_rejects_bad_empty_cluster() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        let root_offset = (RESERVED as usize + 2) * BS;
        write_dir_entry(
            &mut sectors,
            root_offset + 4 * DirEntry::SIZE,
            &file_entry(b"EMPTY   TXT", 0, 0),
        );
        write_dir_entry(
            &mut sectors,
            root_offset + 5 * DirEntry::SIZE,
            &file_entry(b"BADZERO TXT", 1, 0),
        );
        let root = install_test_volume(sectors);
        let mut vfs = Vfs::new();
        vfs.mount_fat32(root).expect("FAT32 mounts into the VFS");

        let empty = vfs.open("/EMPTY.TXT").expect("empty file opens");
        let mut buf = [0u8; 8];
        assert_eq!(vfs.read(empty, &mut buf), Ok(0));
        vfs.close(empty).unwrap();

        let malformed = vfs.open("/BADZERO.TXT").expect("malformed file opens");
        assert_eq!(vfs.read(malformed, &mut buf), Err(VfsError::IoError));
    }

    #[test]
    fn lists_directory_names_without_dot_entries() {
        let _series = TEST_SERIES.lock();
        let root = install_test_volume(build_test_volume());
        let names = root.list_dir_names(&root.root_entry()).unwrap();
        assert_eq!(names, vec!["HELLO.ELF".to_string(), "TESTDIR".to_string()]);
        let sub = root.resolve("/TESTDIR").unwrap();
        assert_eq!(
            root.list_dir_names(&sub).unwrap(),
            vec!["INNER.TXT".to_string()]
        );
        // A file is not a directory.
        let hello = root.resolve("/HELLO.ELF").unwrap();
        assert!(root.list_dir_names(&hello).is_err());
    }

    #[test]
    fn rejects_a_cyclic_directory_cluster_chain() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        let root_offset = (RESERVED as usize + 2) * BS;
        for slot in 0..(BS / DirEntry::SIZE) {
            sectors[root_offset + slot * DirEntry::SIZE] = 0xE5;
        }
        write_fat(&mut sectors, RESERVED as usize, 2, 2);
        let root = install_test_volume(sectors);

        assert_eq!(
            root.list_dir_names(&root.root_entry()),
            Err(VfsError::IoError)
        );
    }

    #[test]
    fn rejects_a_corrupted_cluster_chain() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        // Point the file's first FAT entry at a free (zero) slot: corrupt.
        let fat0 = RESERVED as usize;
        write_fat(&mut sectors, fat0, 3, 0x0000_0000);
        let root = install_test_volume(sectors);
        let hello = root.resolve("/hello.elf").unwrap();
        // Read across the chain so the corrupted link is actually followed.
        let mut buf = [0u8; 32];
        assert_eq!(
            root.read_file_at(&hello, 500, &mut buf),
            Err(VfsError::IoError)
        );
    }

    #[test]
    fn rejects_an_out_of_range_cluster_in_the_fat() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        let fat0 = RESERVED as usize;
        // Cluster 3 -> cluster 999 (beyond the 64-cluster volume).
        write_fat(&mut sectors, fat0, 3, 999);
        let root = install_test_volume(sectors);
        let hello = root.resolve("/hello.elf").unwrap();
        let mut buf = [0u8; 32];
        assert_eq!(
            root.read_file_at(&hello, 500, &mut buf),
            Err(VfsError::IoError)
        );
    }

    #[test]
    fn vfs_serves_fat32_reads_and_directory_listing() {
        let _series = TEST_SERIES.lock();
        let root = install_test_volume(build_test_volume());
        let mut vfs = Vfs::new();
        vfs.mount_fat32(root).expect("FAT32 mounts into the VFS");

        let handle = vfs.open("/HELLO.ELF").expect("open");
        let mut buf = [0u8; 32];
        assert_eq!(vfs.read(handle, &mut buf).unwrap(), 32);
        for (index, byte) in buf.iter().enumerate() {
            assert_eq!(*byte, pattern_byte(index));
        }
        assert_eq!(vfs.read(handle, &mut buf).unwrap(), 32);
        vfs.close(handle).unwrap();

        let dir = vfs.open("/").expect("open root");
        let mut names = [0u8; 64];
        let written = vfs.read_dir(dir, &mut names).unwrap();
        let listing = core::str::from_utf8(&names[..written]).unwrap();
        assert!(listing.contains("HELLO.ELF\n"));
        assert!(listing.contains("TESTDIR\n"));
        vfs.close(dir).unwrap();

        assert_eq!(vfs.open("/missing"), Err(VfsError::NotFound));
        // Persistent mutations stay unavailable in the read-only Phase E mount.
        assert_eq!(
            vfs.create_file_persistent("/x", &mut MemoryDisk { sectors: vec![] }, 0),
            Err(VfsError::NotMounted)
        );
    }

    #[test]
    fn mount_rejects_a_non_fat32_boot_sector() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        // Corrupt the FAT32 signature in the boot sector.
        sectors[82..90].copy_from_slice(b"FAT16   ");
        let mut disk = MemoryDisk { sectors };
        assert!(Fat32Root::mount(&mut disk, 0).is_err());
    }

    #[test]
    fn mount_rejects_an_oversized_fat_cache() {
        let _series = TEST_SERIES.lock();
        let mut sectors = build_test_volume();
        // Claim a FAT far larger than the cache budget.
        sectors[36..40]
            .copy_from_slice(&((MAX_FAT_CACHE_BYTES / BS + 1) as u32).to_le_bytes());
        let mut disk = MemoryDisk { sectors };
        assert!(Fat32Root::mount(&mut disk, 0).is_err());
    }
}