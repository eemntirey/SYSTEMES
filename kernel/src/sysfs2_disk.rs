//! Sector-oriented block-device contract and SYSFS2 volume loading.
//!
//! This module separates the filesystem from the concrete controller. The
//! initial adapter targets the existing synchronous legacy virtio-blk driver.

use alloc::vec;
use alloc::vec::Vec;

use crate::simple_fs2::{SimpleFs2Mut, Sysfs2Error};

pub const SECTOR_SIZE: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockDeviceError {
    OutOfRange,
    Io,
    FlushUnsupported,
}

pub trait SectorDevice {
    fn capacity_sectors(&self) -> u64;
    fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError>;
    fn write_sector(&mut self, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError>;
    fn flush(&mut self) -> Result<(), BlockDeviceError>;
}

/// Safe sector-device facade over the existing legacy virtio-blk driver.
///
/// # Safety
/// The caller must pair the device with the exact frame allocator used when
/// VirtioBlk::configure initialized its DMA queues. Both references must
/// remain exclusively owned for the adapter's lifetime.
pub struct VirtioBlkSectorDevice<'a> {
    device: &'a mut crate::virtio_blk::VirtioBlk,
    allocator: &'a mut crate::memory::PhysicalFrameAllocator,
}

impl<'a> VirtioBlkSectorDevice<'a> {
    pub unsafe fn new(
        device: &'a mut crate::virtio_blk::VirtioBlk,
        allocator: &'a mut crate::memory::PhysicalFrameAllocator,
    ) -> Self {
        Self { device, allocator }
    }
}

impl SectorDevice for VirtioBlkSectorDevice<'_> {
    fn capacity_sectors(&self) -> u64 {
        self.device.capacity_sectors()
    }

    fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
        unsafe { self.device.read_sector(lba, sector, self.allocator) }.map_err(map_virtio_error)
    }

    fn write_sector(&mut self, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
        unsafe { self.device.write_sector(lba, sector, self.allocator) }.map_err(map_virtio_error)
    }

    fn flush(&mut self) -> Result<(), BlockDeviceError> {
        unsafe { self.device.flush() }.map_err(map_virtio_error)
    }
}

fn map_virtio_error(error: crate::virtio_blk::VirtioBlkError) -> BlockDeviceError {
    use crate::virtio_blk::VirtioBlkError;
    match error {
        VirtioBlkError::SectorOutOfRange => BlockDeviceError::OutOfRange,
        VirtioBlkError::UnsupportedRequest => BlockDeviceError::FlushUnsupported,
        _ => BlockDeviceError::Io,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sysfs2DiskError {
    Block(BlockDeviceError),
    InvalidSuperblock,
    InvalidVolumeSize,
    Filesystem(Sysfs2Error),
}

/// Read and fully validate a SYSFS2 volume from a block device.
pub fn load_sysfs2<D: SectorDevice>(device: &mut D, start_lba: u64) -> Result<Vec<u8>, Sysfs2DiskError> {
    crate::sysfs2_journal::with_transaction_lock(|| load_sysfs2_locked(device, start_lba))
}

/// Read, recover and validate one complete volume while holding the same
/// transaction coordinator used by mutations. This prevents a mount snapshot
/// from mixing sectors from two different committed generations.
fn load_sysfs2_locked<D: SectorDevice>(device: &mut D, start_lba: u64) -> Result<Vec<u8>, Sysfs2DiskError> {
    let mut first = [0u8; SECTOR_SIZE];
    device.read_sector(start_lba, &mut first).map_err(Sysfs2DiskError::Block)?;
    if &first[0..6] != b"SYSFS2"
        || u32::from_le_bytes(first[6..10].try_into().map_err(|_| Sysfs2DiskError::InvalidSuperblock)?) != 2
        || u32::from_le_bytes(first[10..14].try_into().map_err(|_| Sysfs2DiskError::InvalidSuperblock)?) != SECTOR_SIZE as u32
    {
        return Err(Sysfs2DiskError::InvalidSuperblock);
    }
    let total_blocks = u32::from_le_bytes(first[14..18].try_into().map_err(|_| Sysfs2DiskError::InvalidSuperblock)?);
    if total_blocks == 0 {
        return Err(Sysfs2DiskError::InvalidVolumeSize);
    }
    let end_lba = start_lba.checked_add(total_blocks as u64).ok_or(Sysfs2DiskError::InvalidVolumeSize)?;
    if end_lba > device.capacity_sectors() {
        return Err(Sysfs2DiskError::InvalidVolumeSize);
    }
    let byte_len = (total_blocks as usize).checked_mul(SECTOR_SIZE).ok_or(Sysfs2DiskError::InvalidVolumeSize)?;
    let mut image = vec![0u8; byte_len];
    image[..SECTOR_SIZE].copy_from_slice(&first);
    for block in 1..total_blocks {
        let mut sector = [0u8; SECTOR_SIZE];
        device.read_sector(start_lba + block as u64, &mut sector).map_err(Sysfs2DiskError::Block)?;
        let offset = block as usize * SECTOR_SIZE;
        image[offset..offset + SECTOR_SIZE].copy_from_slice(&sector);
    }
    crate::sysfs2_journal::recover_sysfs2_locked(device, start_lba, &mut image)
        .map_err(|_| Sysfs2DiskError::InvalidSuperblock)?;
    SimpleFs2Mut::parse(&mut image).map_err(Sysfs2DiskError::Filesystem)?;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    struct MemoryDisk { bytes: Vec<u8>, reads: u64 }

    impl SectorDevice for MemoryDisk {
        fn capacity_sectors(&self) -> u64 { (self.bytes.len() / SECTOR_SIZE) as u64 }
        fn read_sector(&mut self, lba: u64, sector: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = usize::try_from(lba).map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            sector.copy_from_slice(self.bytes.get(start..end).ok_or(BlockDeviceError::OutOfRange)?);
            self.reads += 1;
            Ok(())
        }
        fn write_sector(&mut self, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), BlockDeviceError> {
            let start = usize::try_from(lba).map_err(|_| BlockDeviceError::OutOfRange)?
                .checked_mul(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            let end = start.checked_add(SECTOR_SIZE).ok_or(BlockDeviceError::OutOfRange)?;
            self.bytes.get_mut(start..end).ok_or(BlockDeviceError::OutOfRange)?.copy_from_slice(sector);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), BlockDeviceError> { Ok(()) }
    }

    #[test]
    fn rejects_volume_larger_than_device_before_allocating_image() {
        let mut disk = MemoryDisk { bytes: vec![0; 8 * SECTOR_SIZE], reads: 0 };
        disk.bytes[0..6].copy_from_slice(b"SYSFS2");
        disk.bytes[6..10].copy_from_slice(&2u32.to_le_bytes());
        disk.bytes[10..14].copy_from_slice(&(SECTOR_SIZE as u32).to_le_bytes());
        disk.bytes[14..18].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(load_sysfs2(&mut disk, 0), Err(Sysfs2DiskError::InvalidVolumeSize));
        assert_eq!(disk.reads, 1);
    }

    #[test]
    fn rejects_start_lba_outside_device() {
        let mut disk = MemoryDisk { bytes: vec![0; 8 * SECTOR_SIZE], reads: 0 };
        assert_eq!(load_sysfs2(&mut disk, u64::MAX), Err(Sysfs2DiskError::Block(BlockDeviceError::OutOfRange)));
    }
}
