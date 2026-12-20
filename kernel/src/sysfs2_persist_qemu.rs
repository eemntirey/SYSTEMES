//! Two-boot SYSFS2 persistence test using the real VirtIO block device,
//! loader, redo journal and recovery path.

use systemes_kernel::memory::PhysicalFrameAllocator;
use systemes_kernel::{
    simple_fs2::SimpleFs2Mut,
    sysfs2_disk::{load_sysfs2, SectorDevice, VirtioBlkSectorDevice, SECTOR_SIZE},
    sysfs2_journal::persist_mutation_with_pending_redo,
};

const FILE_NAME: &str = "persist.txt";
const PAYLOAD: &[u8] = b"SYSTEMES SYSFS2 survives a full QEMU reboot.\n";
const COMMIT_MAGIC: &[u8; 8] = b"S2JCOM\0\0";

fn generation(image: &[u8]) -> Result<u64, &'static [u8]> {
    let bytes = image.get(66..74).ok_or(b"superblock generation field missing" as &'static [u8])?;
    Ok(u64::from_le_bytes(bytes.try_into().map_err(|_| b"invalid generation field" as &'static [u8])?))
}

fn open_device(
    allocator: &mut PhysicalFrameAllocator,
) -> Result<systemes_kernel::virtio_blk::VirtioBlk, &'static [u8]> {
    let pci = unsafe { systemes_kernel::pci::discover_virtio_blk() }
        .map_err(|_| b"VirtIO block device not discovered" as &'static [u8])?;
    unsafe { systemes_kernel::virtio_blk::VirtioBlk::configure(pci, allocator) }
        .map_err(|_| b"VirtIO block device initialization failed" as &'static [u8])
}

pub fn write_phase(allocator: &mut PhysicalFrameAllocator) -> Result<(), &'static [u8]> {
    let mut device = open_device(allocator)?;
    let mut disk = unsafe { VirtioBlkSectorDevice::new(&mut device, allocator) };
    let mut mounted = load_sysfs2(&mut disk, 0)
        .map_err(|_| b"initial SYSFS2 volume load or recovery failed" as &'static [u8])?;
    if generation(&mounted)? != 0 {
        return Err(b"write phase expected generation zero");
    }

    let mut candidate = mounted.clone();
    {
        let mut filesystem = SimpleFs2Mut::parse(&mut candidate)
            .map_err(|_| b"initial SYSFS2 image failed validation")?;
        filesystem.create_file_with_data(0, FILE_NAME, PAYLOAD)
            .map_err(|_| b"creating persist.txt with data failed")?;
    }

    let committed_generation = persist_mutation_with_pending_redo(&mut disk, 0, &mut mounted, &candidate)
        .map_err(|_| b"durable redo transaction failed before QEMU shutdown")?;
    if committed_generation != 1 {
        return Err(b"write phase did not produce generation one");
    }

    let mut superblock = [0u8; SECTOR_SIZE];
    disk.read_sector(0, &mut superblock)
        .map_err(|_| b"could not reread home superblock after commit")?;
    if generation(&superblock)? != 0 {
        return Err(b"crash boundary unexpectedly applied the home superblock");
    }
    let journal_start = u32::from_le_bytes(superblock[42..46].try_into()
        .map_err(|_| b"journal start field invalid")?);
    let commit_lba = journal_start as u64 + 9;
    let mut marker = [0u8; SECTOR_SIZE];
    disk.read_sector(commit_lba, &mut marker)
        .map_err(|_| b"could not read durable redo commit marker")?;
    if &marker[..8] != COMMIT_MAGIC {
        return Err(b"durable redo commit marker is missing at shutdown");
    }

    unsafe { systemes_kernel::console::debug_write(
        b"SYSTEMES_TEST: SYSFS2 write phase left durable redo marker; QEMU will power off\r\n"
    ); }
    Ok(())
}

pub fn verify_phase(allocator: &mut PhysicalFrameAllocator) -> Result<(), &'static [u8]> {
    let mut device = open_device(allocator)?;
    let mut disk = unsafe { VirtioBlkSectorDevice::new(&mut device, allocator) };

    let mut old_superblock = [0u8; SECTOR_SIZE];
    disk.read_sector(0, &mut old_superblock)
        .map_err(|_| b"could not read pre-recovery home superblock")?;
    if generation(&old_superblock)? != 0 {
        return Err(b"verify phase did not receive the pre-recovery home image");
    }
    let journal_start = u32::from_le_bytes(old_superblock[42..46].try_into()
        .map_err(|_| b"journal start field invalid")?);
    let commit_lba = journal_start as u64 + 9;
    let mut marker = [0u8; SECTOR_SIZE];
    disk.read_sector(commit_lba, &mut marker)
        .map_err(|_| b"could not read pending redo marker before recovery")?;
    if &marker[..8] != COMMIT_MAGIC {
        return Err(b"verify phase did not find the pending redo marker");
    }

    // load_sysfs2 invokes recover_sysfs2 before parsing or exposing the volume.
    let mut recovered = load_sysfs2(&mut disk, 0)
        .map_err(|_| b"SYSFS2 redo recovery or post-recovery parse failed")?;
    if generation(&recovered)? != 1 {
        return Err(b"recovery did not publish generation one");
    }

    let mut filesystem = SimpleFs2Mut::parse(&mut recovered)
        .map_err(|_| b"recovered SYSFS2 image failed validation")?;
    let inode_index = filesystem.lookup_child(0, FILE_NAME)
        .map_err(|_| b"persist.txt is missing after reboot recovery")?;
    let inode = filesystem.inode(inode_index)
        .map_err(|_| b"persist.txt inode is invalid after recovery")?;
    if inode.size as usize != PAYLOAD.len() {
        return Err(b"persist.txt size does not match the committed payload");
    }
    let mut contents = [0u8; PAYLOAD.len()];
    let read = filesystem.read_file_at(&inode, 0, &mut contents)
        .map_err(|_| b"persist.txt read failed after reboot")?;
    if read != PAYLOAD.len() || contents.as_slice() != PAYLOAD {
        return Err(b"persist.txt content differs after reboot");
    }

    let mut recovered_superblock = [0u8; SECTOR_SIZE];
    disk.read_sector(0, &mut recovered_superblock)
        .map_err(|_| b"could not reread recovered home superblock")?;
    if generation(&recovered_superblock)? != 1 {
        return Err(b"recovered home superblock generation is not one");
    }
    let mut cleared_marker = [0u8; SECTOR_SIZE];
    disk.read_sector(commit_lba, &mut cleared_marker)
        .map_err(|_| b"could not reread redo marker after recovery")?;
    if cleared_marker.iter().any(|byte| *byte != 0) {
        return Err(b"redo commit marker was not cleared after replay");
    }

    unsafe {
        systemes_kernel::console::debug_write(
            b"SYSTEMES_TEST: SYSFS2 recovery replayed pending redo transaction\r\n"
        );
        systemes_kernel::console::debug_write(
            b"SYSTEMES_TEST: SYSFS2 reboot verification passed: persist.txt content and generation=1\r\n"
        );
    }
    Ok(())
}
