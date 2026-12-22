//! Bounded redo journal for SYSFS2 (eight target sectors maximum).
//!
//! Call recover_sysfs2 before exposing a mounted volume. Mutations must write
//! newly allocated file data and flush it before calling commit_redo.

use alloc::vec::Vec;

use crate::simple_fs2::{SimpleFs2Mut, Sysfs2Superblock};
use crate::sysfs2_disk::{BlockDeviceError, SectorDevice, SECTOR_SIZE};
use crate::sync::SpinLock;

/// One global coordinator deliberately serializes every SYSFS2 volume for now.
/// This is conservative but prevents aliased device adapters or duplicate
/// mounted images from interleaving journal and metadata transactions. A
/// per-volume coordinator can replace it once volume identity/lifetime is owned
/// by the mount layer.
static SYSFS2_TRANSACTION_LOCK: SpinLock<()> = SpinLock::new(());

struct InterruptsDisabled {
    #[cfg(target_os = "none")]
    flags: usize,
}

impl InterruptsDisabled {
    fn new() -> Self {
        #[cfg(target_os = "none")]
        {
            let flags: usize;
            // Prevent this CPU from being preempted while it owns the global
            // transaction lock. Device I/O is synchronous and polling-based.
            unsafe {
                core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
            }
            Self { flags }
        }
        #[cfg(not(target_os = "none"))]
        {
            Self {}
        }
    }
}

impl Drop for InterruptsDisabled {
    fn drop(&mut self) {
        #[cfg(target_os = "none")]
        if self.flags & (1 << 9) != 0 {
            // Restore the caller's interrupt-enable state, not an assumed state.
            unsafe { core::arch::asm!("sti", options(nomem, nostack)); }
        }
    }
}

/// Execute a complete SYSFS2 operation under the transaction coordinator.
/// Interrupts are disabled before lock acquisition to avoid same-CPU
/// preemption deadlocks; the guard is dropped before interrupts are restored.
pub(crate) fn with_transaction_lock<R>(operation: impl FnOnce() -> R) -> R {
    let interrupts = InterruptsDisabled::new();
    let lock = SYSFS2_TRANSACTION_LOCK.lock();
    let result = operation();
    drop(lock);
    drop(interrupts);
    result
}

const HEADER_MAGIC: &[u8; 8] = b"S2JHDR\0\0";
const COMMIT_MAGIC: &[u8; 8] = b"S2JCOM\0\0";
const JOURNAL_VERSION: u32 = 2;
const MAX_IMAGES: usize = 8;
const HEADER_CHECKSUM_OFFSET: usize = 88;
const COMMIT_CHECKSUM_OFFSET: usize = 20;
const HEADER_PAIRS_OFFSET: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JournalError {
    Block(BlockDeviceError),
    InvalidVolume,
    InvalidTransaction,
    TooManyImages,
    DuplicateTarget,
    ForbiddenTarget,
    InvalidHeader,
    InvalidCommit,
    InvalidImageChecksum,
    GenerationMismatch,
    ArithmeticOverflow,
}

fn get_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}
fn get_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(offset..offset + 8)?.try_into().ok()?))
}
fn put_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), JournalError> {
    bytes.get_mut(offset..offset + 4).ok_or(JournalError::InvalidTransaction)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}
fn put_u64(bytes: &mut [u8], offset: usize, value: u64) -> Result<(), JournalError> {
    bytes.get_mut(offset..offset + 8).ok_or(JournalError::InvalidTransaction)?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}
fn crc32(bytes: &[u8], zero_range: Option<(usize, usize)>) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for (index, byte) in bytes.iter().enumerate() {
        let value = if zero_range.is_some_and(|(start, end)| index >= start && index < end) { 0 } else { *byte };
        crc ^= value as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
fn all_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| *byte == 0)
}
fn read<D: SectorDevice + ?Sized>(device: &mut D, lba: u64) -> Result<[u8; SECTOR_SIZE], JournalError> {
    let mut sector = [0u8; SECTOR_SIZE];
    device.read_sector(lba, &mut sector).map_err(JournalError::Block)?;
    Ok(sector)
}
fn write<D: SectorDevice + ?Sized>(device: &mut D, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), JournalError> {
    device.write_sector(lba, sector).map_err(JournalError::Block)
}
fn flush<D: SectorDevice + ?Sized>(device: &mut D) -> Result<(), JournalError> {
    device.flush().map_err(JournalError::Block)
}
fn absolute_lba(start_lba: u64, relative: u32) -> Result<u64, JournalError> {
    start_lba.checked_add(relative as u64).ok_or(JournalError::ArithmeticOverflow)
}
fn journal_lba(start_lba: u64, sb: &Sysfs2Superblock, offset: u32) -> Result<u64, JournalError> {
    absolute_lba(start_lba, sb.journal_start.checked_add(offset).ok_or(JournalError::ArithmeticOverflow)?)
}

/// Commit metadata sector images using the specified write/flush ordering.
/// The superblock generation update is included automatically as one redo image,
/// so callers may supply at most seven additional metadata sectors.
pub fn commit_redo<D: SectorDevice>(
    device: &mut D,
    start_lba: u64,
    volume: &mut [u8],
    metadata_images: &[(u32, [u8; SECTOR_SIZE])],
) -> Result<u64, JournalError> {
    with_transaction_lock(|| commit_redo_inner(device, start_lba, volume, metadata_images, true))
}

fn commit_redo_inner<D: SectorDevice + ?Sized>(
    device: &mut D,
    start_lba: u64,
    volume: &mut [u8],
    metadata_images: &[(u32, [u8; SECTOR_SIZE])],
    apply_home: bool,
) -> Result<u64, JournalError> {
    if metadata_images.len() + 1 > MAX_IMAGES {
        return Err(JournalError::TooManyImages);
    }
    // Establish flush support before making any persistent change, and recover
    // any previously committed transaction before accepting a new one.
    flush(device)?;
    if recover_sysfs2_locked(device, start_lba, volume)? {
        // The caller's metadata images were prepared from the pre-recovery
        // snapshot. Do not commit them over the newly recovered generation.
        return Err(JournalError::GenerationMismatch);
    }

    let sb = parse_superblock(volume)?;
    let next_generation = sb.generation.checked_add(1).ok_or(JournalError::ArithmeticOverflow)?;

    let mut images: Vec<(u32, [u8; SECTOR_SIZE])> = Vec::new();
    for (target, image) in metadata_images {
        images.push((*target, *image));
    }
    images.push((0, make_superblock_image(volume, next_generation)?));

    // Re-check the generated superblock image and every target before writing.
    validate_image_targets(volume, &sb, &images)?;
    let mut header = [0u8; SECTOR_SIZE];
    header[0..8].copy_from_slice(HEADER_MAGIC);
    put_u32(&mut header, 8, JOURNAL_VERSION)?;
    put_u64(&mut header, 12, next_generation)?;
    put_u32(&mut header, 20, images.len() as u32)?;
    for (index, (target, image)) in images.iter().enumerate() {
        let pair = HEADER_PAIRS_OFFSET + index * 8;
        put_u32(&mut header, pair, *target)?;
        put_u32(&mut header, pair + 4, crc32(image, None))?;
    }
    put_u32(&mut header, HEADER_CHECKSUM_OFFSET, 0)?;
    let header_crc = crc32(&header, Some((HEADER_CHECKSUM_OFFSET, HEADER_CHECKSUM_OFFSET + 4)));
    put_u32(&mut header, HEADER_CHECKSUM_OFFSET, header_crc)?;

    let journal_header_lba = journal_lba(start_lba, &sb, 0)?;
    let commit_lba = journal_lba(start_lba, &sb, 9)?;
    write(device, journal_header_lba, &header)?;
    for (index, (_, image)) in images.iter().enumerate() {
        write(device, journal_lba(start_lba, &sb, index as u32 + 1)?, image)?;
    }
    flush(device)?;

    let mut commit = [0u8; SECTOR_SIZE];
    commit[0..8].copy_from_slice(COMMIT_MAGIC);
    put_u64(&mut commit, 8, next_generation)?;
    put_u32(&mut commit, 16, header_crc)?;
    put_u32(&mut commit, COMMIT_CHECKSUM_OFFSET, 0)?;
    let commit_crc = crc32(&commit, Some((COMMIT_CHECKSUM_OFFSET, COMMIT_CHECKSUM_OFFSET + 4)));
    put_u32(&mut commit, COMMIT_CHECKSUM_OFFSET, commit_crc)?;
    write(device, commit_lba, &commit)?;
    flush(device)?;

    // The QEMU crash-recovery test deliberately powers off after this durable
    // commit point, leaving home metadata untouched for the next boot to replay.
    if !apply_home {
        return Ok(next_generation);
    }

    for (target, image) in &images {
        write(device, absolute_lba(start_lba, *target)?, image)?;
    }
    flush(device)?;

    let empty = [0u8; SECTOR_SIZE];
    write(device, commit_lba, &empty)?;
    flush(device)?;

    for (target, image) in images {
        let offset = (target as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        volume.get_mut(offset..end).ok_or(JournalError::InvalidVolume)?.copy_from_slice(&image);
    }
    Ok(next_generation)
}

/// Persist a complete in-memory SYSFS2 mutation.
///
/// Changed file-data sectors are written and flushed before the bounded redo
/// transaction. Bitmap, inode-table and directory sectors are committed through
/// the journal. The mounted image is updated only after durable completion.
pub fn persist_mutation<D: SectorDevice + ?Sized>(
    device: &mut D,
    start_lba: u64,
    mounted: &mut [u8],
    mutated: &[u8],
) -> Result<u64, JournalError> {
    with_transaction_lock(|| persist_mutation_inner(device, start_lba, mounted, mutated, false))
}

/// Test-only crash boundary: persist data and a durable redo commit marker, but
/// intentionally skip home-sector application and marker invalidation. A fresh
/// boot must call recover_sysfs2 before exposing the volume.
#[cfg(any(feature = "qemu-sysfs2-persist-write-test", feature = "qemu-sysfs2-persist-verify-test"))]
pub fn persist_mutation_with_pending_redo<D: SectorDevice>(
    device: &mut D,
    start_lba: u64,
    mounted: &mut [u8],
    mutated: &[u8],
) -> Result<u64, JournalError> {
    with_transaction_lock(|| persist_mutation_inner(device, start_lba, mounted, mutated, true))
}

fn persist_mutation_inner<D: SectorDevice + ?Sized>(
    device: &mut D,
    start_lba: u64,
    mounted: &mut [u8],
    mutated: &[u8],
    leave_redo_pending: bool,
) -> Result<u64, JournalError> {
    if mounted.len() != mutated.len() || mounted.len() < SECTOR_SIZE {
        return Err(JournalError::InvalidVolume);
    }
    // Recover a previously committed transaction before writing any new file
    // data. If recovery changes the mounted generation, the candidate was
    // derived from a stale snapshot and must be rebuilt by the caller.
    flush(device)?;
    if recover_sysfs2_locked(device, start_lba, mounted)? {
        return Err(JournalError::GenerationMismatch);
    }
    let sb = parse_superblock(mounted)?;
    let candidate_sb = parse_superblock(mutated)?;
    if mounted[..SECTOR_SIZE] != mutated[..SECTOR_SIZE]
        || sb.total_blocks != candidate_sb.total_blocks
        || sb.inode_count != candidate_sb.inode_count
        || sb.root_inode != candidate_sb.root_inode
        || sb.inode_bitmap_start != candidate_sb.inode_bitmap_start
        || sb.inode_bitmap_blocks != candidate_sb.inode_bitmap_blocks
        || sb.data_bitmap_start != candidate_sb.data_bitmap_start
        || sb.data_bitmap_blocks != candidate_sb.data_bitmap_blocks
        || sb.journal_start != candidate_sb.journal_start
        || sb.journal_blocks != candidate_sb.journal_blocks
        || sb.inode_table_start != candidate_sb.inode_table_start
        || sb.inode_table_blocks != candidate_sb.inode_table_blocks
        || sb.data_start != candidate_sb.data_start
        || sb.data_blocks != candidate_sb.data_blocks
        || sb.generation != candidate_sb.generation {
        return Err(JournalError::InvalidTransaction);
    }
    let device_end = start_lba.checked_add(sb.total_blocks as u64).ok_or(JournalError::ArithmeticOverflow)?;
    if device_end > device.capacity_sectors() { return Err(JournalError::InvalidVolume); }

    let mut mounted_copy = alloc::vec::Vec::from(&*mounted);
    let mounted_fs = SimpleFs2Mut::parse(&mut mounted_copy).map_err(|_| JournalError::InvalidVolume)?;
    let mut candidate = alloc::vec::Vec::from(mutated);
    let candidate_fs = SimpleFs2Mut::parse(&mut candidate).map_err(|_| JournalError::InvalidTransaction)?;
    let mut metadata_images: Vec<(u32, [u8; SECTOR_SIZE])> = Vec::new();
    let mut data_sectors: Vec<u32> = Vec::new();

    for lba in 1..sb.total_blocks {
        let offset = (lba as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        if mounted.get(offset..end) == mutated.get(offset..end) { continue; }

        let in_range = |start: u32, count: u32| lba >= start && lba - start < count;
        if in_range(sb.journal_start, sb.journal_blocks) {
            return Err(JournalError::ForbiddenTarget);
        }
        let is_metadata = in_range(sb.inode_bitmap_start, sb.inode_bitmap_blocks)
            || in_range(sb.data_bitmap_start, sb.data_bitmap_blocks)
            || in_range(sb.inode_table_start, sb.inode_table_blocks);
        let mut is_new_directory_data = false;
        let mut is_new_file_data = false;
        let mut is_old_directory_data = false;
        if lba >= sb.data_start {
            for index in 0..sb.inode_count {
                if let Ok(inode) = candidate_fs.inode(index) {
                    if inode.block_count != 0 {
                        let first = sb.data_start.checked_add(inode.first_block).ok_or(JournalError::ArithmeticOverflow)?;
                        let end = first.checked_add(inode.block_count).ok_or(JournalError::ArithmeticOverflow)?;
                        if lba >= first && lba < end {
                            if inode.is_directory() { is_new_directory_data = true; }
                            else { is_new_file_data = true; }
                        }
                    }
                }
            }
            for index in 0..sb.inode_count {
                if let Ok(inode) = mounted_fs.inode(index) {
                    if inode.is_directory() && inode.block_count != 0 {
                        let first = sb.data_start.checked_add(inode.first_block).ok_or(JournalError::ArithmeticOverflow)?;
                        let end = first.checked_add(inode.block_count).ok_or(JournalError::ArithmeticOverflow)?;
                        if lba >= first && lba < end { is_old_directory_data = true; break; }
                    }
                }
            }
        }
        if is_metadata || is_new_directory_data {
            if metadata_images.len() + 1 >= MAX_IMAGES {
                return Err(JournalError::TooManyImages);
            }
            let mut image = [0u8; SECTOR_SIZE];
            image.copy_from_slice(mutated.get(offset..end).ok_or(JournalError::InvalidVolume)?);
            metadata_images.push((lba, image));
        } else if is_old_directory_data && is_new_file_data {
            // Do not overwrite a directory still visible in the old namespace
            // with file contents before its freeing transaction commits.
            return Err(JournalError::InvalidTransaction);
        } else if is_old_directory_data {
            // A directory extent released by this mutation is no longer
            // reachable after commit. Leave its old disk bytes untouched.
            continue;
        } else if lba >= sb.data_start {
            data_sectors.push(lba);
        } else {
            return Err(JournalError::ForbiddenTarget);
        }
    }

    // Validate the complete post-image before writing any ordinary file data.
    if !metadata_images.is_empty() {
        let next_generation = sb.generation.checked_add(1).ok_or(JournalError::ArithmeticOverflow)?;
        let mut redo_images = metadata_images.clone();
        redo_images.push((0, make_superblock_image(mounted, next_generation)?));
        validate_image_targets(mounted, &sb, &redo_images)?;
    }

    for lba in data_sectors.iter().copied() {
        let offset = (lba as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let mut sector = [0u8; SECTOR_SIZE];
        sector.copy_from_slice(mutated.get(offset..end).ok_or(JournalError::InvalidVolume)?);
        write(device, absolute_lba(start_lba, lba)?, &sector)?;
    }

    if metadata_images.is_empty() {
        if leave_redo_pending {
            return Err(JournalError::InvalidTransaction);
        }
        if !data_sectors.is_empty() { flush(device)?; }
        mounted.copy_from_slice(mutated);
        return Ok(sb.generation);
    }

    let generation = commit_redo_inner(device, start_lba, mounted, &metadata_images, !leave_redo_pending)?;
    if leave_redo_pending {
        return Ok(generation);
    }
    let mut committed_superblock = [0u8; SECTOR_SIZE];
    committed_superblock.copy_from_slice(&mounted[..SECTOR_SIZE]);
    mounted.copy_from_slice(mutated);
    mounted[..SECTOR_SIZE].copy_from_slice(&committed_superblock);
    Ok(generation)
}

fn make_superblock_image(volume: &[u8], generation: u64) -> Result<[u8; SECTOR_SIZE], JournalError> {
    let mut image = [0u8; SECTOR_SIZE];
    image.copy_from_slice(volume.get(..SECTOR_SIZE).ok_or(JournalError::InvalidVolume)?);
    put_u64(&mut image, 66, generation)?;
    put_u32(&mut image, 74, 0)?;
    let checksum = crc32(&image, Some((74, 78)));
    put_u32(&mut image, 74, checksum)?;
    Ok(image)
}

/// Replay a committed transaction before mounting SYSFS2. Repeating recovery
/// after a crash is safe: the target sectors are overwritten with identical images.
pub fn recover_sysfs2<D: SectorDevice>(
    device: &mut D,
    start_lba: u64,
    volume: &mut [u8],
) -> Result<bool, JournalError> {
    with_transaction_lock(|| recover_sysfs2_locked(device, start_lba, volume))
}

/// Recovery entry point for callers that already hold the global transaction
/// coordinator (notably the complete mount/read/recovery sequence).
pub(crate) fn recover_sysfs2_locked<D: SectorDevice + ?Sized>(
    device: &mut D,
    start_lba: u64,
    volume: &mut [u8],
) -> Result<bool, JournalError> {
    recover_sysfs2_inner(device, start_lba, volume)
}

fn recover_sysfs2_inner<D: SectorDevice + ?Sized>(
    device: &mut D,
    start_lba: u64,
    volume: &mut [u8],
) -> Result<bool, JournalError> {
    let sb = parse_superblock(volume)?;
    let device_end = start_lba.checked_add(sb.total_blocks as u64).ok_or(JournalError::ArithmeticOverflow)?;
    if device_end > device.capacity_sectors() { return Err(JournalError::InvalidVolume); }
    let commit_lba = journal_lba(start_lba, &sb, 9)?;
    let commit = read(device, commit_lba)?;
    if all_zero(&commit) {
        return Ok(false);
    }
    if &commit[0..8] != COMMIT_MAGIC
        || get_u32(&commit, COMMIT_CHECKSUM_OFFSET).is_none()
        || crc32(&commit, Some((COMMIT_CHECKSUM_OFFSET, COMMIT_CHECKSUM_OFFSET + 4)))
            != get_u32(&commit, COMMIT_CHECKSUM_OFFSET).ok_or(JournalError::InvalidCommit)?
    {
        return Err(JournalError::InvalidCommit);
    }
    let generation = get_u64(&commit, 8).ok_or(JournalError::InvalidCommit)?;
    let expected_header_crc = get_u32(&commit, 16).ok_or(JournalError::InvalidCommit)?;
    let header = read(device, journal_lba(start_lba, &sb, 0)?)?;
    if &header[0..8] != HEADER_MAGIC
        || get_u32(&header, 8) != Some(JOURNAL_VERSION)
        || get_u64(&header, 12) != Some(generation)
        || get_u32(&header, HEADER_CHECKSUM_OFFSET) != Some(expected_header_crc)
        || crc32(&header, Some((HEADER_CHECKSUM_OFFSET, HEADER_CHECKSUM_OFFSET + 4))) != expected_header_crc
    {
        return Err(JournalError::InvalidHeader);
    }
    let count = get_u32(&header, 20).ok_or(JournalError::InvalidHeader)? as usize;
    if count == 0 || count > MAX_IMAGES {
        return Err(JournalError::InvalidHeader);
    }
    if generation != sb.generation && generation != sb.generation.checked_add(1).ok_or(JournalError::ArithmeticOverflow)? {
        return Err(JournalError::GenerationMismatch);
    }

    let mut images: Vec<(u32, [u8; SECTOR_SIZE])> = Vec::new();
    for index in 0..count {
        let pair = HEADER_PAIRS_OFFSET + index * 8;
        let target = get_u32(&header, pair).ok_or(JournalError::InvalidHeader)?;
        let expected_crc = get_u32(&header, pair + 4).ok_or(JournalError::InvalidHeader)?;
        let image = read(device, journal_lba(start_lba, &sb, index as u32 + 1)?)?;
        if crc32(&image, None) != expected_crc {
            return Err(JournalError::InvalidImageChecksum);
        }
        images.push((target, image));
    }
    validate_image_targets(volume, &sb, &images)?;
    // Do not touch home locations unless the device confirms flush support.
    flush(device)?;
    let sb_image = images.iter().find(|(target, _)| *target == 0)
        .map(|(_, image)| image).ok_or(JournalError::InvalidHeader)?;
    if get_u64(sb_image, 66) != Some(generation)
        || get_u32(sb_image, 74) != Some(crc32(sb_image, Some((74, 78))))
    {
        return Err(JournalError::InvalidHeader);
    }

    for (target, image) in &images {
        write(device, absolute_lba(start_lba, *target)?, image)?;
    }
    flush(device)?;
    let empty = [0u8; SECTOR_SIZE];
    write(device, commit_lba, &empty)?;
    flush(device)?;

    for (target, image) in images {
        let offset = (target as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        volume.get_mut(offset..end).ok_or(JournalError::InvalidVolume)?.copy_from_slice(&image);
    }
    // A final parser check prevents callers from exposing a malformed image.
    SimpleFs2Mut::parse(volume).map_err(|_| JournalError::InvalidVolume)?;
    Ok(true)
}

fn parse_superblock(volume: &[u8]) -> Result<Sysfs2Superblock, JournalError> {
    if volume.len() < SECTOR_SIZE || &volume[0..6] != b"SYSFS2"
        || get_u32(volume, 6) != Some(2) || get_u32(volume, 10) != Some(SECTOR_SIZE as u32) {
        return Err(JournalError::InvalidVolume);
    }
    let expected = get_u32(volume, 74).ok_or(JournalError::InvalidVolume)?;
    if crc32(&volume[..SECTOR_SIZE], Some((74, 78))) != expected {
        return Err(JournalError::InvalidVolume);
    }
    let sb = Sysfs2Superblock {
        total_blocks: get_u32(volume, 14).ok_or(JournalError::InvalidVolume)?,
        inode_count: get_u32(volume, 18).ok_or(JournalError::InvalidVolume)?,
        root_inode: get_u32(volume, 22).ok_or(JournalError::InvalidVolume)?,
        inode_bitmap_start: get_u32(volume, 26).ok_or(JournalError::InvalidVolume)?,
        inode_bitmap_blocks: get_u32(volume, 30).ok_or(JournalError::InvalidVolume)?,
        data_bitmap_start: get_u32(volume, 34).ok_or(JournalError::InvalidVolume)?,
        data_bitmap_blocks: get_u32(volume, 38).ok_or(JournalError::InvalidVolume)?,
        journal_start: get_u32(volume, 42).ok_or(JournalError::InvalidVolume)?,
        journal_blocks: get_u32(volume, 46).ok_or(JournalError::InvalidVolume)?,
        inode_table_start: get_u32(volume, 50).ok_or(JournalError::InvalidVolume)?,
        inode_table_blocks: get_u32(volume, 54).ok_or(JournalError::InvalidVolume)?,
        data_start: get_u32(volume, 58).ok_or(JournalError::InvalidVolume)?,
        data_blocks: get_u32(volume, 62).ok_or(JournalError::InvalidVolume)?,
        generation: get_u64(volume, 66).ok_or(JournalError::InvalidVolume)?,
    };
    let end = (sb.total_blocks as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::InvalidVolume)?;
    let inode_bitmap_required = sb.inode_count.checked_add(4095).ok_or(JournalError::InvalidVolume)? / 4096;
    let data_bitmap_required = sb.data_blocks.checked_add(4095).ok_or(JournalError::InvalidVolume)? / 4096;
    let inode_bytes = sb.inode_count.checked_mul(64).ok_or(JournalError::InvalidVolume)?;
    let inode_table_required = inode_bytes.checked_add(511).ok_or(JournalError::InvalidVolume)? / 512;
    if sb.total_blocks == 0 || sb.inode_count == 0 || sb.root_inode >= sb.inode_count
        || sb.inode_bitmap_blocks < inode_bitmap_required
        || sb.data_bitmap_blocks < data_bitmap_required
        || sb.inode_table_blocks < inode_table_required
        || sb.journal_blocks != 10 || volume.len() != end
        || sb.inode_bitmap_start != 1
        || sb.data_bitmap_start != sb.inode_bitmap_start.checked_add(sb.inode_bitmap_blocks).ok_or(JournalError::InvalidVolume)?
        || sb.journal_start != sb.data_bitmap_start.checked_add(sb.data_bitmap_blocks).ok_or(JournalError::InvalidVolume)?
        || sb.inode_table_start != sb.journal_start.checked_add(10).ok_or(JournalError::InvalidVolume)?
        || sb.data_start != sb.inode_table_start.checked_add(sb.inode_table_blocks).ok_or(JournalError::InvalidVolume)?
        || sb.data_start.checked_add(sb.data_blocks).ok_or(JournalError::InvalidVolume)? != sb.total_blocks {
        return Err(JournalError::InvalidVolume);
    }
    Ok(sb)
}

fn validate_image_targets(
    volume: &[u8],
    sb: &Sysfs2Superblock,
    images: &[(u32, [u8; SECTOR_SIZE])],
) -> Result<(), JournalError> {
    if images.is_empty() || images.len() > MAX_IMAGES {
        return Err(JournalError::TooManyImages);
    }
    let mut seen = [u32::MAX; MAX_IMAGES];
    let mut saw_superblock = false;
    for (index, (target, image)) in images.iter().enumerate() {
        if seen[..index].contains(target) { return Err(JournalError::DuplicateTarget); }
        seen[index] = *target;
        if *target >= sb.total_blocks { return Err(JournalError::ForbiddenTarget); }
        if *target == 0 {
            saw_superblock = true;
            let next_generation = sb.generation.checked_add(1).ok_or(JournalError::ArithmeticOverflow)?;
            let image_generation = get_u64(image, 66).ok_or(JournalError::InvalidTransaction)?;
            if image.get(0..66) != volume.get(0..66)
                || image.get(78..SECTOR_SIZE) != volume.get(78..SECTOR_SIZE)
                || (image_generation != sb.generation && image_generation != next_generation)
                || get_u32(image, 74) != Some(crc32(image, Some((74, 78)))) {
                return Err(JournalError::InvalidTransaction);
            }
            continue;
        }
        let in_range = |start: u32, count: u32| {
            target.checked_sub(start).is_some_and(|delta| delta < count)
        };
        let metadata = in_range(sb.inode_bitmap_start, sb.inode_bitmap_blocks)
            || in_range(sb.data_bitmap_start, sb.data_bitmap_blocks)
            || in_range(sb.inode_table_start, sb.inode_table_blocks);
        let mut directory_data = false;
        // Determine directory extents from the transaction's post-image view.
        // This also works during recovery after only some target sectors reached disk.
        for inode_index in 0..sb.inode_count {
            let bitmap_byte_lba = sb.inode_bitmap_start + (inode_index / 4096);
            let bitmap_sector = sector_from_overlay(volume, images, bitmap_byte_lba)?;
            let bit = inode_index % 4096;
            if bitmap_sector[(bit / 8) as usize] & (1 << (bit % 8)) == 0 { continue; }
            let record_offset = (sb.inode_table_start as usize)
                .checked_mul(SECTOR_SIZE)
                .and_then(|v| v.checked_add(inode_index as usize * 64))
                .ok_or(JournalError::ArithmeticOverflow)?;
            let record_sector = (record_offset / SECTOR_SIZE) as u32;
            let record = sector_from_overlay(volume, images, record_sector)?;
            let local = record_offset % SECTOR_SIZE;
            if get_u16(&record, local).is_some_and(|mode| mode & 1 != 0) {
                let first = get_u32(&record, local + 6).ok_or(JournalError::InvalidTransaction)?;
                let count = get_u32(&record, local + 10).ok_or(JournalError::InvalidTransaction)?;
                let data_first = sb.data_start.checked_add(first).ok_or(JournalError::ArithmeticOverflow)?;
                let data_end = data_first.checked_add(count).ok_or(JournalError::ArithmeticOverflow)?;
                if *target >= data_first && *target < data_end { directory_data = true; break; }
            }
        }
        if !metadata && !directory_data { return Err(JournalError::ForbiddenTarget); }
    }
    if !saw_superblock { return Err(JournalError::InvalidTransaction); }

    // The post-transaction image must pass the complete filesystem validator
    // before any journal commit can be published or replayed.
    let mut candidate = alloc::vec::Vec::from(volume);
    for (target, image) in images {
        let offset = (*target as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
        candidate.get_mut(offset..end).ok_or(JournalError::InvalidVolume)?.copy_from_slice(image);
    }
    SimpleFs2Mut::parse(&mut candidate).map_err(|_| JournalError::InvalidTransaction)?;
    Ok(())
}

fn get_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?))
}

fn sector_from_overlay(
    volume: &[u8],
    images: &[(u32, [u8; SECTOR_SIZE])],
    lba: u32,
) -> Result<[u8; SECTOR_SIZE], JournalError> {
    if let Some((_, image)) = images.iter().find(|(target, _)| *target == lba) {
        return Ok(*image);
    }
    let offset = (lba as usize).checked_mul(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
    let end = offset.checked_add(SECTOR_SIZE).ok_or(JournalError::ArithmeticOverflow)?;
    let bytes = volume.get(offset..end).ok_or(JournalError::InvalidVolume)?;
    let mut sector = [0u8; SECTOR_SIZE];
    sector.copy_from_slice(bytes);
    Ok(sector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    struct MemoryDisk { bytes: Vec<u8>, flushes: usize, writes: usize, fail_write_at: Option<usize>, flush_supported: bool }
    impl SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 { (self.bytes.len() / SECTOR_SIZE) as u64 }
        fn read_sector(&mut self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = usize::try_from(lba).map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            out.copy_from_slice(self.bytes.get(start..end).ok_or(BlockDeviceError::OutOfRange)?);
            Ok(())
        }
        fn write_sector(&mut self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            if self.fail_write_at == Some(self.writes + 1) { return Err(BlockDeviceError::Io); }
            let start = usize::try_from(lba).map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            self.bytes.get_mut(start..end).ok_or(BlockDeviceError::OutOfRange)?.copy_from_slice(data);
            self.writes += 1;
            Ok(())
        }
        fn flush(&mut self) -> Result<(), BlockDeviceError> { self.flushes += 1; if self.flush_supported { Ok(()) } else { Err(BlockDeviceError::FlushUnsupported) } }
    }

    fn fixture() -> Vec<u8> {
        let (inodes, blocks) = (8u32, 16u32);
        let ib = 1u32;
        let db = 1u32;
        let ibs = 1u32;
        let dbs = 2u32;
        let js = 3u32;
        let its = 13u32;
        let it = 1u32;
        let ds = 14u32;
        let total = ds + blocks;
        let mut v = vec![0u8; total as usize * SECTOR_SIZE];
        v[0..6].copy_from_slice(b"SYSFS2");
        put_u32(&mut v, 6, 2).unwrap(); put_u32(&mut v, 10, 512).unwrap();
        put_u32(&mut v, 14, total).unwrap(); put_u32(&mut v, 18, inodes).unwrap();
        put_u32(&mut v, 22, 0).unwrap(); put_u32(&mut v, 26, ibs).unwrap();
        put_u32(&mut v, 30, ib).unwrap(); put_u32(&mut v, 34, dbs).unwrap();
        put_u32(&mut v, 38, db).unwrap(); put_u32(&mut v, 42, js).unwrap();
        put_u32(&mut v, 46, 10).unwrap(); put_u32(&mut v, 50, its).unwrap();
        put_u32(&mut v, 54, it).unwrap(); put_u32(&mut v, 58, ds).unwrap();
        put_u32(&mut v, 62, blocks).unwrap();
        v[ibs as usize * 512] = 1;
        for bit in inodes..4096 { v[ibs as usize * 512 + bit as usize / 8] |= 1 << (bit % 8); }
        for bit in blocks..4096 { v[dbs as usize * 512 + bit as usize / 8] |= 1 << (bit % 8); }
        let root = its as usize * 512;
        v[root..root + 2].copy_from_slice(&1u16.to_le_bytes());
        v[root + 14..root + 18].copy_from_slice(b"root");
        let crc = crc32(&v[..512], Some((74, 78)));
        put_u32(&mut v, 74, crc).unwrap();
        v
    }

    fn disk_from_image(image: &[u8]) -> MemoryDisk {
        MemoryDisk { bytes: image.to_vec(), flushes: 0, writes: 0, fail_write_at: None, flush_supported: true }
    }

    #[test]
    fn commits_metadata_and_advances_generation_after_all_flush_barriers() {
        let mut image = fixture();
        let mut disk = disk_from_image(&image);
        let mut inode_sector = [0u8; SECTOR_SIZE];
        inode_sector.copy_from_slice(&image[13 * SECTOR_SIZE..14 * SECTOR_SIZE]);
        inode_sector[14..18].copy_from_slice(b"ROOT");
        assert_eq!(commit_redo(&mut disk, 0, &mut image, &[(13, inode_sector)]), Ok(1));
        assert_eq!(disk.flushes, 5);
        let mut fs_image = image.clone();
        let fs = SimpleFs2Mut::parse(&mut fs_image).unwrap();
        assert_eq!(fs.superblock.generation, 1);
        assert_eq!(fs.inode(0).unwrap().name_str(), Some("ROOT"));
        let disk_name = &disk.bytes[13 * SECTOR_SIZE + 14..13 * SECTOR_SIZE + 18];
        assert_eq!(disk_name, b"ROOT");
    }

    #[test]
    fn refuses_persistent_mutation_when_flush_is_unsupported() {
        let mut image = fixture();
        let mut disk = disk_from_image(&image);
        disk.flush_supported = false;
        let mut inode_sector = [0u8; SECTOR_SIZE];
        inode_sector.copy_from_slice(&image[13 * SECTOR_SIZE..14 * SECTOR_SIZE]);
        inode_sector[14..18].copy_from_slice(b"ROOT");
        assert_eq!(
            commit_redo(&mut disk, 0, &mut image, &[(13, inode_sector)]),
            Err(JournalError::Block(BlockDeviceError::FlushUnsupported))
        );
        assert_eq!(disk.writes, 0);
        assert_eq!(get_u64(&image, 66), Some(0));
    }

    #[test]
    fn persists_complete_mutated_image_and_updates_mounted_generation() {
        let mut mounted = fixture();
        let mut mutated = mounted.clone();
        mutated[13 * SECTOR_SIZE + 14..13 * SECTOR_SIZE + 18].copy_from_slice(b"ROOT");
        let mut disk = disk_from_image(&mounted);
        assert_eq!(persist_mutation(&mut disk, 0, &mut mounted, &mutated), Ok(1));
        assert_eq!(&disk.bytes[13 * SECTOR_SIZE + 14..13 * SECTOR_SIZE + 18], b"ROOT");
        assert_eq!(SimpleFs2Mut::parse(&mut mounted).unwrap().superblock.generation, 1);
    }

    #[test]
    fn rejects_duplicate_and_file_data_targets_before_writing_journal() {
        let image = fixture();
        let mut disk = disk_from_image(&image);
        let mut mutable = image.clone();
        let sector = [0u8; SECTOR_SIZE];
        assert_eq!(commit_redo(&mut disk, 0, &mut mutable, &[(13, sector), (13, sector)]), Err(JournalError::DuplicateTarget));
        assert_eq!(disk.writes, 0);
        assert_eq!(commit_redo(&mut disk, 0, &mut mutable, &[(14, sector)]), Err(JournalError::ForbiddenTarget));
        assert_eq!(disk.writes, 0);
    }

    #[test]
    fn crash_after_durable_commit_replays_transaction_idempotently() {
        let mut image = fixture();
        let mut disk = disk_from_image(&image);
        let mut inode_sector = [0u8; SECTOR_SIZE];
        inode_sector.copy_from_slice(&image[13 * SECTOR_SIZE..14 * SECTOR_SIZE]);
        inode_sector[14..18].copy_from_slice(b"ROOT");
        // Writes 1..3 are header + redo images; write 4 is commit marker.
        // Fail on write 5, the first home-location application, after commit flush.
        disk.fail_write_at = Some(5);
        assert_eq!(
            commit_redo(&mut disk, 0, &mut image, &[(13, inode_sector)]),
            Err(JournalError::Block(BlockDeviceError::Io))
        );
        assert_eq!(get_u64(&image, 66), Some(0));
        disk.fail_write_at = None;
        assert_eq!(recover_sysfs2(&mut disk, 0, &mut image), Ok(true));
        assert_eq!(recover_sysfs2(&mut disk, 0, &mut image), Ok(false));
        let fs = SimpleFs2Mut::parse(&mut image).unwrap();
        assert_eq!(fs.superblock.generation, 1);
        assert_eq!(fs.inode(0).unwrap().name_str(), Some("ROOT"));
    }

    #[test]
    fn crash_before_commit_does_not_publish_redo_images() {
        let mut image = fixture();
        let mut disk = disk_from_image(&image);
        let mut inode_sector = [0u8; SECTOR_SIZE];
        inode_sector.copy_from_slice(&image[13 * SECTOR_SIZE..14 * SECTOR_SIZE]);
        inode_sector[14..18].copy_from_slice(b"ROOT");
        // The commit-marker write is the fourth write and fails.
        disk.fail_write_at = Some(4);
        assert_eq!(
            commit_redo(&mut disk, 0, &mut image, &[(13, inode_sector)]),
            Err(JournalError::Block(BlockDeviceError::Io))
        );
        disk.fail_write_at = None;
        assert_eq!(recover_sysfs2(&mut disk, 0, &mut image), Ok(false));
        let fs = SimpleFs2Mut::parse(&mut image).unwrap();
        assert_eq!(fs.superblock.generation, 0);
        assert_eq!(fs.inode(0).unwrap().name_str(), Some("root"));
    }


    /// Disk model with volatile writes and a durable image advanced only by a
    /// successful flush. power_cut() discards every unflushed write, then a
    /// fresh recovery pass runs against the bytes that survived the cut.
    struct PowerCutDisk {
        durable: Vec<u8>,
        volatile: Vec<u8>,
        writes: usize,
        flushes: usize,
        fail_write_at: Option<usize>,
        fail_flush_at: Option<usize>,
    }

    impl PowerCutDisk {
        fn from_image(image: &[u8]) -> Self {
            Self {
                durable: image.to_vec(),
                volatile: image.to_vec(),
                writes: 0,
                flushes: 0,
                fail_write_at: None,
                fail_flush_at: None,
            }
        }

        fn power_cut(&mut self) {
            self.volatile.copy_from_slice(&self.durable);
            self.fail_write_at = None;
            self.fail_flush_at = None;
        }

        fn durable_image(&self) -> Vec<u8> {
            self.durable.clone()
        }
    }

    impl SectorDevice for PowerCutDisk {
        fn capacity_sectors(&self) -> u64 {
            (self.volatile.len() / SECTOR_SIZE) as u64
        }

        fn read_sector(
            &mut self,
            lba: u64,
            out: &mut [u8; SECTOR_SIZE],
        ) -> Result<(), BlockDeviceError> {
            let start = usize::try_from(lba)
                .map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE)
                .ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            out.copy_from_slice(self.volatile.get(start..end).ok_or(BlockDeviceError::OutOfRange)?);
            Ok(())
        }

        fn write_sector(
            &mut self,
            lba: u64,
            data: &[u8; SECTOR_SIZE],
        ) -> Result<(), BlockDeviceError> {
            self.writes += 1;
            if self.fail_write_at == Some(self.writes) {
                return Err(BlockDeviceError::Io);
            }
            let start = usize::try_from(lba)
                .map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE)
                .ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            self.volatile
                .get_mut(start..end)
                .ok_or(BlockDeviceError::OutOfRange)?
                .copy_from_slice(data);
            Ok(())
        }

        fn flush(&mut self) -> Result<(), BlockDeviceError> {
            self.flushes += 1;
            if self.fail_flush_at == Some(self.flushes) {
                return Err(BlockDeviceError::Io);
            }
            self.durable.copy_from_slice(&self.volatile);
            Ok(())
        }
    }

    fn root_name(volume: &[u8]) -> String {
        let mut copy = volume.to_vec();
        let fs = SimpleFs2Mut::parse(&mut copy).unwrap();
        fs.inode(0).unwrap().name_str().unwrap().to_string()
    }

    fn commit_root_rename(
        disk: &mut PowerCutDisk,
        volume: &mut [u8],
    ) -> Result<u64, JournalError> {
        let mut inode_sector = [0u8; SECTOR_SIZE];
        inode_sector.copy_from_slice(&volume[13 * SECTOR_SIZE..14 * SECTOR_SIZE]);
        inode_sector[14..18].copy_from_slice(b"ROOT");
        commit_redo(disk, 0, volume, &[(13, inode_sector)])
    }

    fn recover_after_power_cut(disk: &mut PowerCutDisk) -> (bool, Vec<u8>) {
        disk.power_cut();
        let mut recovered = disk.durable_image();
        let replayed = recover_sysfs2(disk, 0, &mut recovered).unwrap();
        (replayed, recovered)
    }

    #[test]
    fn every_sector_write_cut_recovers_to_the_old_or_committed_image() {
        // With two redo images (the inode sector and superblock), the exact
        // write sequence is: header, image 0, image 1, commit, home SB,
        // home inode, clear commit. Fail each operation in turn.
        for failed_write in 1..=7 {
            let initial = fixture();
            let mut disk = PowerCutDisk::from_image(&initial);
            disk.fail_write_at = Some(failed_write);
            let mut mounted = initial.clone();
            assert_eq!(
                commit_root_rename(&mut disk, &mut mounted),
                Err(JournalError::Block(BlockDeviceError::Io)),
                "write cut {failed_write} should interrupt the transaction"
            );

            let (replayed, recovered) = recover_after_power_cut(&mut disk);
            let commit_was_durable = failed_write >= 5;
            assert_eq!(
                replayed, commit_was_durable,
                "unexpected recovery decision after write cut {failed_write}"
            );
            assert_eq!(
                root_name(&recovered),
                if commit_was_durable { "ROOT" } else { "root" },
                "wrong namespace image after write cut {failed_write}"
            );
            let mut recovered_for_parse = recovered.clone();
            let fs = SimpleFs2Mut::parse(&mut recovered_for_parse).unwrap();
            assert_eq!(fs.superblock.generation, if commit_was_durable { 1 } else { 0 });
        }
    }

    #[test]
    fn transaction_coordinator_never_allows_overlapping_critical_sections() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::thread;

        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let mut workers = Vec::new();
        for _ in 0..6 {
            let active = Arc::clone(&active);
            let maximum = Arc::clone(&maximum);
            workers.push(thread::spawn(move || {
                for _ in 0..100 {
                    with_transaction_lock(|| {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        maximum.fetch_max(now, Ordering::SeqCst);
                        for _ in 0..200 {
                            core::hint::spin_loop();
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            }));
        }
        for worker in workers {
            worker.join().expect("transaction worker");
        }
        assert_eq!(maximum.load(Ordering::SeqCst), 1);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn every_flush_cut_recovers_to_the_old_or_committed_image() {
        // Flush 1 is the preflight capability barrier; 2 persists redo images;
        // 3 persists the commit marker; 4 persists home sectors; 5 persists
        // marker invalidation. A failed flush never advances durable bytes.
        for failed_flush in 1..=5 {
            let initial = fixture();
            let mut disk = PowerCutDisk::from_image(&initial);
            disk.fail_flush_at = Some(failed_flush);
            let mut mounted = initial.clone();
            assert_eq!(
                commit_root_rename(&mut disk, &mut mounted),
                Err(JournalError::Block(BlockDeviceError::Io)),
                "flush cut {failed_flush} should interrupt the transaction"
            );

            let (replayed, recovered) = recover_after_power_cut(&mut disk);
            let commit_was_durable = failed_flush >= 4;
            assert_eq!(
                replayed, commit_was_durable,
                "unexpected recovery decision after flush cut {failed_flush}"
            );
            assert_eq!(
                root_name(&recovered),
                if commit_was_durable { "ROOT" } else { "root" },
                "wrong namespace image after flush cut {failed_flush}"
            );
            let mut recovered_for_parse = recovered.clone();
            let fs = SimpleFs2Mut::parse(&mut recovered_for_parse).unwrap();
            assert_eq!(fs.superblock.generation, if commit_was_durable { 1 } else { 0 });
        }
    }


    fn candidate_with_file_data(initial: &[u8]) -> Vec<u8> {
        let mut candidate = initial.to_vec();
        let payload = vec![0x5Au8; 700];
        let mut fs = SimpleFs2Mut::parse(&mut candidate).unwrap();
        fs.create_file_with_data(0, "payload.bin", &payload).unwrap();
        drop(fs);
        candidate
    }

    fn assert_recovered_file_state(image: &[u8]) {
        let mut checked = image.to_vec();
        let fs = SimpleFs2Mut::parse(&mut checked).expect("recovered SYSFS2 invariants");
        match fs.superblock.generation {
            0 => assert_eq!(fs.lookup_child(0, "payload.bin"), Err(crate::simple_fs2::Sysfs2Error::NotFound)),
            1 => {
                let index = fs.lookup_child(0, "payload.bin").expect("committed directory entry");
                let inode = fs.inode(index).expect("committed inode");
                assert_eq!(inode.size, 700);
                assert_eq!(inode.block_count, 2);
                let start = (fs.superblock.data_start + inode.first_block) as usize * SECTOR_SIZE;
                assert_eq!(&checked[start..start + 700], vec![0x5Au8; 700].as_slice());
            }
            generation => panic!("unexpected generation after one mutation: {generation}"),
        }
    }

    #[test]
    fn every_file_creation_write_cut_preserves_bitmap_inode_extent_and_directory_invariants() {
        let initial = fixture();
        let candidate = candidate_with_file_data(&initial);

        let mut successful_disk = PowerCutDisk::from_image(&initial);
        let mut successful_mounted = initial.clone();
        assert_eq!(persist_mutation(&mut successful_disk, 0, &mut successful_mounted, &candidate), Ok(1));
        let write_count = successful_disk.writes;
        assert!(write_count > 7, "mutation must cover data and redo/home writes");

        for failed_write in 1..=write_count {
            let mut disk = PowerCutDisk::from_image(&initial);
            disk.fail_write_at = Some(failed_write);
            let mut mounted = initial.clone();
            assert!(
                persist_mutation(&mut disk, 0, &mut mounted, &candidate).is_err(),
                "write cut {failed_write} must interrupt the mutation"
            );

            disk.power_cut();
            let mut recovered = disk.durable_image();
            let _ = recover_sysfs2(&mut disk, 0, &mut recovered).unwrap();
            assert_recovered_file_state(&recovered);
            // A second boot/recovery pass must preserve the exact validated image.
            let first_recovered = recovered.clone();
            assert_eq!(recover_sysfs2(&mut disk, 0, &mut recovered), Ok(false));
            assert_eq!(recovered, first_recovered, "recovery changed image after write cut {failed_write}");
        }
    }

    #[test]
    fn every_file_creation_flush_cut_preserves_generation_and_namespace_atomicity() {
        let initial = fixture();
        let candidate = candidate_with_file_data(&initial);

        let mut successful_disk = PowerCutDisk::from_image(&initial);
        let mut successful_mounted = initial.clone();
        assert_eq!(persist_mutation(&mut successful_disk, 0, &mut successful_mounted, &candidate), Ok(1));
        let flush_count = successful_disk.flushes;
        assert!(flush_count >= 6, "mutation must exercise data, redo, commit and home flushes");

        for failed_flush in 1..=flush_count {
            let mut disk = PowerCutDisk::from_image(&initial);
            disk.fail_flush_at = Some(failed_flush);
            let mut mounted = initial.clone();
            assert!(
                persist_mutation(&mut disk, 0, &mut mounted, &candidate).is_err(),
                "flush cut {failed_flush} must interrupt the mutation"
            );

            disk.power_cut();
            let mut recovered = disk.durable_image();
            let _ = recover_sysfs2(&mut disk, 0, &mut recovered).unwrap();
            assert_recovered_file_state(&recovered);
            let first_recovered = recovered.clone();
            assert_eq!(recover_sysfs2(&mut disk, 0, &mut recovered), Ok(false));
            assert_eq!(recovered, first_recovered, "recovery changed image after flush cut {failed_flush}");
        }
    }

    #[test]
    fn committed_file_creation_replay_is_idempotent_across_repeated_recovery_passes() {
        let initial = fixture();
        let candidate = candidate_with_file_data(&initial);
        let mut disk = PowerCutDisk::from_image(&initial);
        let mut mounted = initial.clone();
        assert_eq!(persist_mutation_inner(&mut disk, 0, &mut mounted, &candidate, true), Ok(1));

        disk.power_cut();
        let mut recovered = disk.durable_image();
        assert_eq!(recover_sysfs2(&mut disk, 0, &mut recovered), Ok(true));
        assert_recovered_file_state(&recovered);
        let committed = recovered.clone();
        for _ in 0..3 {
            assert_eq!(recover_sysfs2(&mut disk, 0, &mut recovered), Ok(false));
            assert_eq!(recovered, committed);
        }
    }

}
