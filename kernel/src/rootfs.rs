//! Root filesystem bring-up from the SYSFS image served by virtio-blk.
//!
//! The disk is optional: a boot without a virtio-blk device (or with an image
//! that does not parse) keeps running and reports a diagnostic instead of
//! stopping the kernel.

use alloc::{boxed::Box, vec::Vec};
use crate::sysfs2_disk::{BlockDeviceError, SectorDevice, SECTOR_SIZE as SYSFS2_SECTOR_SIZE};

#[cfg(feature = "fat32")]
use crate::fat32::root::Fat32Root;
use crate::{
    memory::PhysicalFrameAllocator,
    pci,
    simple_fs::SimpleFs,
    sysfs2_disk::{load_sysfs2, VirtioBlkSectorDevice},
    sync::SpinLock,
    vfs::{FileHandle, Vfs, VfsError},
    virtio_blk::VirtioBlk,
};

/// Upper bound on the boot-time SYSFS image so a bad disk cannot exhaust the heap.
pub const MAX_ROOT_IMAGE_BYTES: usize = 256 * 1024;
const SECTOR_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootFsError {
    DeviceNotFound,
    DeviceInitialization,
    DiskRead,
    InvalidImage,
    Allocation,
    Mount,
}

static ROOT: SpinLock<Option<Vfs<'static>>> = SpinLock::new(None);
static ROOT_DISK: SpinLock<Option<RootDisk>> = SpinLock::new(None);

struct RootDisk {
    device: VirtioBlk,
    dma_frame: u64,
    start_lba: u64,
}

struct RootDiskSectorDevice<'a> { disk: &'a mut RootDisk }

impl SectorDevice for RootDiskSectorDevice<'_> {
    fn capacity_sectors(&self) -> u64 { self.disk.device.capacity_sectors() }
    fn read_sector(&mut self, lba: u64, sector: &mut [u8; SYSFS2_SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
        // SAFETY: dma_frame was reserved at mount and is exclusively owned by RootDisk.
        unsafe { self.disk.device.read_sector_with_dma_frame(lba, sector, self.disk.dma_frame) }
            .map_err(map_block_error)
    }
    fn write_sector(&mut self, lba: u64, sector: &[u8; SYSFS2_SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
        // SAFETY: dma_frame was reserved at mount and is exclusively owned by RootDisk.
        unsafe { self.disk.device.write_sector_with_dma_frame(lba, sector, self.disk.dma_frame) }
            .map_err(map_block_error)
    }
    fn flush(&mut self) -> Result<(), BlockDeviceError> {
        // SAFETY: the device is exclusively borrowed through ROOT_DISK.
        unsafe { self.disk.device.flush() }.map_err(map_block_error)
    }
}

fn map_block_error(error: crate::virtio_blk::VirtioBlkError) -> BlockDeviceError {
    match error {
        crate::virtio_blk::VirtioBlkError::SectorOutOfRange => BlockDeviceError::OutOfRange,
        crate::virtio_blk::VirtioBlkError::UnsupportedRequest => BlockDeviceError::FlushUnsupported,
        _ => BlockDeviceError::Io,
    }
}

#[cfg(feature = "fat32")]
fn header_u32(header: &[u8; SECTOR_BYTES], offset: usize) -> u32 {
    // SAFETY-free: the offsets are constants well inside the 512-byte sector.
    u32::from_le_bytes(header[offset..offset + 4].try_into().expect("sector slice"))
}

/// True when the boot sector describes a FAT32 volume: boot signature, the
/// "FAT32   " file-system type tag, a non-zero 32-bit FAT size and a valid
/// root cluster. The full geometry validation happens in `Fat32Root::mount`.
#[cfg(feature = "fat32")]
fn is_fat32_header(header: &[u8; SECTOR_BYTES]) -> bool {
    header[510] == 0x55
        && header[511] == 0xAA
        && &header[82..90] == b"FAT32   "
        && header_u32(header, 36) != 0
        && header_u32(header, 44) >= 2
}

/// Sector reader installed into the FAT32 root once ROOT_DISK is published.
/// It runs under the ROOT lock (VFS operation) and takes ROOT_DISK second,
/// matching the established ROOT -> ROOT_DISK lock order.
#[cfg(feature = "fat32")]
fn fat32_read_sector(lba: u64, sector: &mut [u8; SECTOR_BYTES]) -> Result<(), ()> {
    let mut disk = ROOT_DISK.lock();
    let disk = disk.as_mut().ok_or(())?;
    // SAFETY: dma_frame was reserved at mount and is exclusively owned by RootDisk.
    unsafe { disk.device.read_sector_with_dma_frame(lba, sector, disk.dma_frame) }
        .map_err(|_| ())
}

/// Read, validate and mount the SYSFS image exposed by virtio-blk.
///
/// Returns the number of sectors that were read. On success the mounted VFS is
/// published for `with_root`.
pub fn mount(allocator: &mut PhysicalFrameAllocator) -> Result<u64, RootFsError> {
    unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs mount start\r\n"); }
    // SAFETY: PCI enumeration only reads configuration space of the boot machine.
    let device = unsafe { pci::discover_virtio_blk() }.map_err(|_| RootFsError::DeviceNotFound)?;
    // SAFETY: the device was just discovered and no other code owns it.
    unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs virtio device discovered\r\n"); }
    let mut block = unsafe { VirtioBlk::configure(device, allocator) }
        .map_err(|_| RootFsError::DeviceInitialization)?;

    unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs virtio configured\r\n"); }
    let mut header = [0u8; SECTOR_BYTES];
    // SAFETY: sector 0 is always addressable and `header` is a 512-byte buffer.
    unsafe { block.read_sector(0, &mut header, allocator) }
        .map_err(|_| RootFsError::DiskRead)?;

    unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs header read\r\n"); }
    if &header[0..6] == b"SYSFS2" {
        // Enforce the rootfs memory budget before load_sysfs2 allocates the image.
        let total_blocks = u32::from_le_bytes(header[14..18].try_into().map_err(|_| RootFsError::InvalidImage)?);
        let image_size = (total_blocks as usize).checked_mul(SECTOR_BYTES).ok_or(RootFsError::InvalidImage)?;
        if !valid_image_size(image_size) { return Err(RootFsError::InvalidImage); }
        // The loader performs journal recovery and complete SYSFS2 validation before mount.
        unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs SYSFS2 load begin\r\n"); }
        let image = {
            let mut sector_device = unsafe { VirtioBlkSectorDevice::new(&mut block, allocator) };
            load_sysfs2(&mut sector_device, 0).map_err(|_| RootFsError::InvalidImage)?
        };
        unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs SYSFS2 load complete\r\n"); }
        if !valid_image_size(image.len()) { return Err(RootFsError::InvalidImage); }
        let sectors = (image.len() / SECTOR_BYTES) as u64;
        let dma_frame = allocator.allocate_frame().ok_or(RootFsError::Allocation)?;
        if dma_frame % crate::memory::PAGE_SIZE != 0
            || dma_frame.checked_add(crate::memory::PAGE_SIZE).is_none_or(|end| end > crate::paging::IDENTITY_MAP_BYTES)
        {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Allocation);
        }
        let mut vfs = Vfs::new();
        if vfs.mount_sysfs2(image).is_err() {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Mount);
        }
        let mut root = ROOT.lock();
        let mut disk = ROOT_DISK.lock();
        if root.is_some() || disk.is_some() {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Mount);
        }
        *root = Some(vfs);
        *disk = Some(RootDisk { device: block, dma_frame, start_lba: 0 });
        return Ok(sectors);
    }

    #[cfg(feature = "fat32")]
    if is_fat32_header(&header) {
        unsafe { crate::console::debug_write(b"SYSTEMES_TEST: rootfs FAT32 detected\r\n"); }
        // Validate geometry and cache the FAT while the block device is still
        // owned locally; the published reader hook is only invoked after the
        // volume is mounted.
        let fat_root = {
            // SAFETY: `block` and `allocator` are exclusively owned during mount.
            let mut sector_device = unsafe { VirtioBlkSectorDevice::new(&mut block, allocator) };
            Fat32Root::mount(&mut sector_device, 0).map_err(|_| RootFsError::InvalidImage)?
        };
        let dma_frame = allocator.allocate_frame().ok_or(RootFsError::Allocation)?;
        if dma_frame % crate::memory::PAGE_SIZE != 0
            || dma_frame
                .checked_add(crate::memory::PAGE_SIZE)
                .is_none_or(|end| end > crate::paging::IDENTITY_MAP_BYTES)
        {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Allocation);
        }
        let mut fat_root = fat_root;
        fat_root.attach_reader(fat32_read_sector);
        let mut vfs = Vfs::new();
        if vfs.mount_fat32(fat_root).is_err() {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Mount);
        }
        let total_sectors = header_u32(&header, 32) as u64;
        let mut root = ROOT.lock();
        let mut disk = ROOT_DISK.lock();
        if root.is_some() || disk.is_some() {
            let _ = allocator.free_frame(dma_frame);
            return Err(RootFsError::Mount);
        }
        *root = Some(vfs);
        *disk = Some(RootDisk { device: block, dma_frame, start_lba: 0 });
        unsafe { crate::console::debug_write(b"SYSTEMES: FAT32 root mounted from virtio-blk\r\n"); }
        return Ok(total_sectors);
    }

    let image_size =
        SimpleFs::required_image_size(&header).map_err(|_| RootFsError::InvalidImage)?;
    if !valid_image_size(image_size) {
        return Err(RootFsError::InvalidImage);
    }

    let mut image = Vec::new();
    image
        .try_reserve_exact(image_size)
        .map_err(|_| RootFsError::Allocation)?;
    image.resize(image_size, 0);
    image[..SECTOR_BYTES].copy_from_slice(&header);
    for sector in 1..image_size / SECTOR_BYTES {
        let mut contents = [0u8; SECTOR_BYTES];
        // SAFETY: `sector` is inside the image bounds validated above.
        unsafe { block.read_sector(sector as u64, &mut contents, allocator) }
            .map_err(|_| RootFsError::DiskRead)?;
        let offset = sector * SECTOR_BYTES;
        image[offset..offset + SECTOR_BYTES].copy_from_slice(&contents);
    }

    // The root filesystem lives for the whole kernel lifetime, so the image is
    // intentionally leaked to give the VFS a `'static` borrow.
    let image: &'static [u8] = Box::leak(image.into_boxed_slice());
    let filesystem = SimpleFs::parse(image).map_err(|_| RootFsError::InvalidImage)?;
    let mut vfs = Vfs::new();
    vfs.mount(filesystem).map_err(|_| RootFsError::Mount)?;

    let mut root = ROOT.lock();
    if root.is_some() {
        return Err(RootFsError::Mount);
    }
    *root = Some(vfs);
    Ok((image_size / SECTOR_BYTES) as u64)
}

fn valid_image_size(image_size: usize) -> bool {
    (SECTOR_BYTES..=MAX_ROOT_IMAGE_BYTES).contains(&image_size)
        && image_size % SECTOR_BYTES == 0
}

/// Run a journal-backed SYSFS2 block operation while retaining exclusive
/// ownership of the mounted virtio device and its reserved DMA frame.
pub(crate) fn with_sysfs2_disk<R>(f: impl FnOnce(&mut dyn SectorDevice, u64) -> R) -> Option<R> {
    #[cfg(not(test))]
    unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 ROOT_DISK lock begin\\r\\n"); }
    let mut disk = ROOT_DISK.lock();
    #[cfg(not(test))]
    unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 ROOT_DISK lock acquired\\r\\n"); }
    let disk = disk.as_mut()?;
    let start_lba = disk.start_lba;
    let mut adapter = RootDiskSectorDevice { disk };
    Some(f(&mut adapter, start_lba))
}

/// Create a file through the mounted SYSFS2 VFS and commit it to the block device.
pub(crate) fn create_sysfs2_file(path: &str) -> Result<(), VfsError> {
    #[cfg(not(test))]
    unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 ROOT lock begin\\r\\n"); }
    let result = with_root(|vfs| {
        #[cfg(not(test))]
        unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 ROOT lock acquired\\r\\n"); }
        with_sysfs2_disk(|device, start_lba| {
            #[cfg(not(test))]
            unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 persistent create begin\\r\\n"); }
            let result = vfs.create_file_persistent(path, device, start_lba);
            #[cfg(not(test))]
            unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 persistent create return\\r\\n"); }
            result
        })
    });
    #[cfg(not(test))]
    unsafe { crate::console::debug_write(b"SYSTEMES_TRACE: SYSFS2 ROOT operation return\\r\\n"); }
    match result {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Create a directory through SYSFS2 and commit it to the block device.
pub(crate) fn create_sysfs2_dir(path: &str) -> Result<(), VfsError> {
    match with_root(|vfs| with_sysfs2_disk(|device, start_lba| {
        vfs.create_dir_persistent(path, device, start_lba)
    })) {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Remove a regular file through SYSFS2 and durably reclaim its inode and extent.
pub(crate) fn remove_sysfs2_file(path: &str) -> Result<(), VfsError> {
    match with_root(|vfs| with_sysfs2_disk(|device, start_lba| {
        vfs.remove_file_persistent(path, device, start_lba)
    })) {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Remove an empty directory through SYSFS2 and durably reclaim its inode and extent.
pub(crate) fn remove_sysfs2_empty_dir(path: &str) -> Result<(), VfsError> {
    match with_root(|vfs| with_sysfs2_disk(|device, start_lba| {
        vfs.remove_empty_dir_persistent(path, device, start_lba)
    })) {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Truncate a regular file through SYSFS2 and durably commit the new logical size.
pub(crate) fn truncate_sysfs2_file(path: &str, size: u32) -> Result<(), VfsError> {
    match with_root(|vfs| with_sysfs2_disk(|device, start_lba| {
        vfs.truncate_file_persistent(path, size, device, start_lba)
    })) {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Persist bytes at an open SYSFS2 VFS handle's current offset.
pub(crate) fn write_sysfs2_file(handle: FileHandle, bytes: &[u8]) -> Result<usize, VfsError> {
    match with_root(|vfs| with_sysfs2_disk(|device, start_lba| {
        vfs.write_persistent(handle, bytes, device, start_lba)
    })) {
        Some(Some(result)) => result,
        _ => Err(VfsError::NotMounted),
    }
}

/// Run `f` on the mounted root filesystem, or return `None` when none is mounted.
pub fn with_root<R>(f: impl FnOnce(&mut Vfs<'static>) -> R) -> Option<R> {
    let mut root = ROOT.lock();
    root.as_mut().map(f)
}

/// Read an entire file from the root filesystem if mounted.
pub fn read_file(path: &str) -> Option<Vec<u8>> {
    with_root(|vfs| {
        let handle = vfs.open(path).ok()?;
        let mut contents = Vec::new();
        let mut chunk = [0u8; SECTOR_BYTES];
        loop {
            match vfs.read(handle, &mut chunk) {
                Ok(0) => break,
                Ok(n) => contents.extend_from_slice(&chunk[..n]),
                Err(_) => {
                    contents.clear();
                    break;
                }
            }
        }
        let _ = vfs.close(handle);
        if contents.is_empty() {
            None
        } else {
            Some(contents)
        }
    })
    .flatten()
}

/// Returns true if a root filesystem is currently mounted.
pub fn is_mounted() -> bool {
    with_root(|_| ()).is_some()
}

/// Test-only helper: install a read-only SYSFS image as the root filesystem so
/// host unit tests can exercise `rootfs::read_file` and the ELF loader's VFS
/// path. The image must outlive the test (leaked static).
#[cfg(test)]
pub(crate) fn install_test_root(image: &'static [u8]) -> Result<(), RootFsError> {
    let filesystem = SimpleFs::parse(image).map_err(|_| RootFsError::InvalidImage)?;
    let mut vfs = Vfs::new();
    vfs.mount(filesystem).map_err(|_| RootFsError::Mount)?;
    let mut root = ROOT.lock();
    if root.is_some() {
        return Err(RootFsError::Mount);
    }
    *root = Some(vfs);
    Ok(())
}

/// Test-only helper: remove the test root filesystem so other tests observe an
/// unmounted state.
#[cfg(test)]
pub(crate) fn remove_test_root() {
    let mut root = ROOT.lock();
    *root = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_whole_sectors_within_the_budget() {
        assert!(valid_image_size(3 * SECTOR_BYTES));
        assert!(valid_image_size(MAX_ROOT_IMAGE_BYTES));
        assert!(!valid_image_size(0));
        assert!(!valid_image_size(SECTOR_BYTES - 1));
        assert!(!valid_image_size(SECTOR_BYTES + 1));
        assert!(!valid_image_size(MAX_ROOT_IMAGE_BYTES + SECTOR_BYTES));
    }

    #[test]
    fn without_a_mount_the_root_is_absent() {
        // The static starts empty and only `mount` can fill it; the host test
        // binary never calls `mount`, so the accessor must not invent a VFS.
        assert!(with_root(|_| ()).is_none());
        assert!(!is_mounted());
        assert!(read_file("/shell").is_none());
    }

    #[cfg(feature = "fat32")]
    #[test]
    fn fat32_header_detection_requires_signature_tag_and_geometry() {
        let mut header = [0u8; SECTOR_BYTES];
        // A well-formed FAT32 boot sector marker.
        header[0] = 0xEB;
        header[510] = 0x55;
        header[511] = 0xAA;
        header[82..90].copy_from_slice(b"FAT32   ");
        header[36..40].copy_from_slice(&1u32.to_le_bytes()); // FATSz32
        header[44..48].copy_from_slice(&2u32.to_le_bytes()); // RootClus
        assert!(is_fat32_header(&header));

        // Missing boot signature.
        header[511] = 0x00;
        assert!(!is_fat32_header(&header));
        header[511] = 0xAA;
        // Wrong file-system type tag.
        header[82..90].copy_from_slice(b"FAT16   ");
        assert!(!is_fat32_header(&header));
        header[82..90].copy_from_slice(b"FAT32   ");
        // Zero FAT size.
        header[36..40].copy_from_slice(&0u32.to_le_bytes());
        assert!(!is_fat32_header(&header));
        header[36..40].copy_from_slice(&1u32.to_le_bytes());
        // Invalid root cluster.
        header[44..48].copy_from_slice(&1u32.to_le_bytes());
        assert!(!is_fat32_header(&header));
        // A SYSFS2 header must not be mistaken for FAT32.
        let mut sysfs2 = [0u8; SECTOR_BYTES];
        sysfs2[0..6].copy_from_slice(b"SYSFS2");
        sysfs2[510] = 0x55;
        sysfs2[511] = 0xAA;
        assert!(!is_fat32_header(&sysfs2));
    }
}