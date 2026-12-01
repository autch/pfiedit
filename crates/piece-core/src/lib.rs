//! P/ECE のフラッシュイメージ (PFI) とフラッシュファイルシステム (PFFS) を扱うライブラリ。
//!
//! PFFS の操作は [`Flash`] トレイト（フラッシュの読み出しと 4KB セクタ単位の書き換え）の
//! 上に実装されている。PFI ファイル ([`PfiImage`]) と実機 (`piece-usb` クレート) は
//! どちらも [`Flash`] を実装するので、同じ [`Pffs`] のコードで扱える。

mod error;
mod flash;
pub mod pex;
mod pffs;
mod pfi;
pub mod srf;
mod sysinfo;

pub use error::{Error, Result};
pub use flash::{
    FLASH_TOP, Flash, SECTOR_SIZE, SectorUpdate, WearStats, sector_count, update_sector, update_sector_data,
};
pub use pffs::{
    Batch, DirEntry, FAT_END, FAT_FREE, FAT_INVALID, FAT_SYSTEM, FileEntry, MAX_DIR, MAX_FAT, MasterBlock,
    NameError, OverwritePolicy, PFFS_SIGNATURE, Pffs, Problem, Severity, suggest_name, validate_name,
};
pub use pfi::{FlashSize, PFI_IMAGE_OFFSET, PFI_SIGNATURE, PfiImage};
pub use sysinfo::SystemInfo;
