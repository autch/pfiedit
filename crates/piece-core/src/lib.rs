//! Library for P/ECE flash images (PFI) and the P/ECE flash file system (PFFS).
//!
//! The PFFS operations are implemented on top of the [`Flash`] trait (reading the flash and rewriting
//! it in 4 KiB sectors). PFI files ([`PfiImage`]) and real devices (the `piece-usb` crate) both
//! implement [`Flash`], so the same [`Pffs`] code works with either.

mod error;
pub mod fileset;
mod flash;
pub mod pex;
mod pffs;
mod pfi;
pub mod program;
pub mod srf;
mod sysinfo;
pub mod update;

pub use error::{Error, Result};
pub use flash::{
    FLASH_TOP, Flash, SECTOR_SIZE, SectorUpdate, WearStats, rewrite_sector, sector_count, update_sector,
    update_sector_data,
};
pub use pffs::{
    Batch, Defragmented, DirEntry, FAT_END, FAT_FREE, FAT_INVALID, FAT_SYSTEM, FileEntry, MAX_DIR, MAX_FAT,
    MasterBlock, NameError, OverwritePolicy, PFFS_SIGNATURE, Pffs, Problem, Severity, Space, defragment,
    suggest_name, validate_name,
};
pub use pfi::{FlashSize, PFI_IMAGE_OFFSET, PFI_SIGNATURE, PfiImage};
pub use sysinfo::SystemInfo;
