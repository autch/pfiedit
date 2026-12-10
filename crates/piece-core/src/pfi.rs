use std::io::Write;
use std::path::Path;

use crate::{Error, FLASH_TOP, Flash, Result, SECTOR_SIZE, SystemInfo};

/// Signature of the PFI header (the bytes in the file are `'1' 'I' 'F' 'P'`).
/// The low 8 bits are treated as a version and are not compared.
pub const PFI_SIGNATURE: u32 = 0x5046_4931;

/// Size of the header (signature 4 + offset 4 + SYSTEMINFO 32).
const PFI_HEADER_LEN: usize = 8 + SystemInfo::LEN;

/// Offset of the flash contents in newly written PFI files (16-byte aligned).
/// Old PFI files use 40, so readers must always follow the value in the header.
pub const PFI_IMAGE_OFFSET: u32 = 48;

/// Signature found near the beginning of all.bin (at offset 8).
const KERNEL_SIGNATURE: &[u8] = b"Piece Kernel Program";

/// Where all.bin is placed: right after the first two sectors (the emergency kernel area).
const KERNEL_OFFSET: usize = 2 * SECTOR_SIZE;

/// Reset vector of the device (0xc02004, little-endian). mkpfi puts it in the first sector.
const BOOT_VECTOR: [u8; 4] = [0x04, 0x20, 0xc0, 0x00];

/// Flash size of a newly created PFI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashSize {
    /// 512 KiB (SST39VF400A, early P/ECE units)
    K512,
    /// 2 MiB (SST39VF160)
    M2,
}

impl FlashSize {
    pub fn bytes(self) -> usize {
        match self {
            FlashSize::K512 => 512 << 10,
            FlashSize::M2 => 2 << 20,
        }
    }
}

/// A PFI image loaded into memory.
#[derive(Debug, Clone)]
pub struct PfiImage {
    sysinfo: SystemInfo,
    /// Signature of the loaded file (kept to preserve the version in the low 8 bits).
    signature: u32,
    /// Offset of the flash contents in the loaded file (for information only).
    source_offset: u32,
    /// Flash contents (`flash_size()` bytes starting at `FLASH_TOP`).
    data: Vec<u8>,
    modified: bool,
}

impl PfiImage {
    /// Load from the bytes of a PFI file. If the file is short, the missing part is filled with 0xff.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < PFI_HEADER_LEN {
            return Err(Error::Truncated {
                what: "PFI header",
                len: bytes.len(),
            });
        }
        let signature = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if signature & 0xffff_ff00 != PFI_SIGNATURE & 0xffff_ff00 {
            return Err(Error::NotPfi);
        }
        let offset = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if (offset as usize) < PFI_HEADER_LEN {
            return Err(Error::BadSystemInfo(format!(
                "image offset is too small ({offset})"
            )));
        }
        let sysinfo = SystemInfo::from_bytes(&bytes[8..PFI_HEADER_LEN])?;
        sysinfo.validate()?;

        let size = sysinfo.flash_size();
        let mut data = vec![0xff; size];
        let body = bytes.get(offset as usize..).unwrap_or(&[]);
        let n = body.len().min(size);
        data[..n].copy_from_slice(&body[..n]);

        Ok(PfiImage {
            sysinfo,
            signature,
            source_offset: offset,
            data,
            modified: false,
        })
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_bytes(&std::fs::read(path)?)
    }

    /// Serialize into a PFI file (the flash contents are always placed at offset 48).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PFI_IMAGE_OFFSET as usize + self.data.len());
        out.extend_from_slice(&self.signature.to_le_bytes());
        out.extend_from_slice(&PFI_IMAGE_OFFSET.to_le_bytes());
        out.extend_from_slice(&self.sysinfo.to_bytes());
        out.resize(PFI_IMAGE_OFFSET as usize, 0xff);
        out.extend_from_slice(&self.data);
        out
    }

    /// Write a temporary file in the same directory, then replace the target with it.
    pub fn save(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
        let result = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&self.to_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result?;
        self.modified = false;
        Ok(())
    }

    /// Create a new PFI from all.bin (a kernel image), like mkpfi.
    ///
    /// The emergency kernel in the first two sectors of a real device is not part of all.bin,
    /// so only the reset vector is put in the first sector (the emulator boots from there).
    pub fn from_all_bin(all_bin: &[u8], size: FlashSize) -> Result<Self> {
        let sig_ok = all_bin
            .get(8..8 + KERNEL_SIGNATURE.len())
            .is_some_and(|s| s == KERNEL_SIGNATURE);
        if !sig_ok {
            return Err(Error::NotAllBin);
        }
        let flash = size.bytes();
        if KERNEL_OFFSET + all_bin.len() > flash {
            return Err(Error::AllBinTooLarge { size: all_bin.len() });
        }
        let mut sysinfo = SystemInfo::DEFAULT;
        sysinfo.pffs_end = FLASH_TOP + flash as u32;

        let mut data = vec![0xff; flash];
        data[..4].copy_from_slice(&BOOT_VECTOR);
        data[KERNEL_OFFSET..KERNEL_OFFSET + all_bin.len()].copy_from_slice(all_bin);

        Ok(PfiImage {
            sysinfo,
            signature: PFI_SIGNATURE,
            source_offset: PFI_IMAGE_OFFSET,
            data,
            modified: true,
        })
    }

    /// Create from flash contents read from a device (or elsewhere) and its SYSTEMINFO.
    pub fn from_flash_contents(sysinfo: SystemInfo, mut data: Vec<u8>) -> Result<Self> {
        sysinfo.validate()?;
        data.resize(sysinfo.flash_size(), 0xff);
        Ok(PfiImage {
            sysinfo,
            signature: PFI_SIGNATURE,
            source_offset: PFI_IMAGE_OFFSET,
            data,
            modified: true,
        })
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Offset of the flash contents in the loaded file (40 for the old format).
    pub fn source_offset(&self) -> u32 {
        self.source_offset
    }

    /// Whether the image was modified since it was last loaded or saved.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Replace SYSTEMINFO. Changing the PFFS range also changes the size of the flash.
    pub fn set_sysinfo(&mut self, sysinfo: SystemInfo) -> Result<()> {
        sysinfo.validate()?;
        self.data.resize(sysinfo.flash_size(), 0xff);
        self.sysinfo = sysinfo;
        self.modified = true;
        Ok(())
    }

    fn range(&self, addr: u32, len: usize) -> Result<std::ops::Range<usize>> {
        let start = addr.checked_sub(FLASH_TOP).map(|o| o as usize);
        match start {
            Some(s) if s.checked_add(len).is_some_and(|e| e <= self.data.len()) => Ok(s..s + len),
            _ => Err(Error::OutOfRange { addr, len }),
        }
    }
}

impl Flash for PfiImage {
    fn sysinfo(&self) -> &SystemInfo {
        &self.sysinfo
    }

    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
        let r = self.range(addr, buf.len())?;
        buf.copy_from_slice(&self.data[r]);
        Ok(())
    }

    fn erase_sector(&mut self, addr: u32) -> Result<()> {
        if addr.wrapping_sub(FLASH_TOP) as usize % SECTOR_SIZE != 0 {
            return Err(Error::Unaligned(addr));
        }
        let r = self.range(addr, SECTOR_SIZE)?;
        self.data[r].fill(0xff);
        self.modified = true;
        Ok(())
    }

    /// Like the real NOR flash, programming only clears bits (AND with the current value).
    fn program(&mut self, addr: u32, data: &[u8]) -> Result<()> {
        let offset = addr.wrapping_sub(FLASH_TOP) as usize % SECTOR_SIZE;
        if offset + data.len() > SECTOR_SIZE {
            return Err(Error::SectorOverflow(offset + data.len()));
        }
        let r = self.range(addr, data.len())?;
        for (d, &s) in self.data[r].iter_mut().zip(data) {
            *d &= s;
        }
        self.modified = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_all_bin() -> Vec<u8> {
        let mut b = vec![0u8; 0x100];
        b[8..8 + KERNEL_SIGNATURE.len()].copy_from_slice(KERNEL_SIGNATURE);
        b
    }

    #[test]
    fn from_all_bin_layout() {
        let pfi = PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap();
        assert_eq!(pfi.data().len(), 512 << 10);
        assert_eq!(&pfi.data()[..4], &BOOT_VECTOR);
        assert!(pfi.data()[4..KERNEL_OFFSET].iter().all(|&b| b == 0xff));
        assert_eq!(
            &pfi.data()[KERNEL_OFFSET + 8..KERNEL_OFFSET + 28],
            KERNEL_SIGNATURE
        );
        assert_eq!(pfi.sysinfo().pffs_end, 0x00c8_0000);
    }

    #[test]
    fn rewrite_sector_rewrites_even_unchanged_contents() {
        use crate::{SectorUpdate, rewrite_sector, update_sector};
        let mut pfi = PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap();
        let addr = pfi.sysinfo().pffs_top;
        let data = [0x12, 0x34, 0xff, 0xff];
        update_sector(&mut pfi, addr, &data).unwrap();
        assert_eq!(
            update_sector(&mut pfi, addr, &data).unwrap(),
            SectorUpdate::Unchanged
        );
        assert_eq!(
            rewrite_sector(&mut pfi, addr, &data).unwrap(),
            SectorUpdate::ErasedAndProgrammed
        );
        let mut back = [0u8; 8];
        pfi.read(addr, &mut back).unwrap();
        assert_eq!(back, [0x12, 0x34, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn rejects_non_all_bin() {
        assert!(matches!(
            PfiImage::from_all_bin(&[0; 64], FlashSize::M2),
            Err(Error::NotAllBin)
        ));
    }

    #[test]
    fn bytes_roundtrip_and_old_offset() {
        let pfi = PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap();
        let bytes = pfi.to_bytes();
        assert_eq!(&bytes[0..4], b"1IFP");
        let back = PfiImage::from_bytes(&bytes).unwrap();
        assert_eq!(back.data(), pfi.data());

        // old format with offset 40
        let mut old = bytes[..PFI_HEADER_LEN].to_vec();
        old[4..8].copy_from_slice(&40u32.to_le_bytes());
        old.extend_from_slice(pfi.data());
        let back = PfiImage::from_bytes(&old).unwrap();
        assert_eq!(back.source_offset(), 40);
        assert_eq!(back.data(), pfi.data());
    }

    /// Flash that programs like the kernel's pceFlashWrite: the data goes to one SRAM staging area that
    /// keeps what earlier writes left there, and the length is rounded up to whole halfwords.
    struct KernelLikeFlash {
        inner: PfiImage,
        staging: Vec<u8>,
        lengths: Vec<usize>,
    }

    impl Flash for KernelLikeFlash {
        fn sysinfo(&self) -> &SystemInfo {
            self.inner.sysinfo()
        }
        fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
            self.inner.read(addr, buf)
        }
        fn erase_sector(&mut self, addr: u32) -> Result<()> {
            self.inner.erase_sector(addr)
        }
        fn program(&mut self, addr: u32, data: &[u8]) -> Result<()> {
            self.lengths.push(data.len());
            self.staging[..data.len()].copy_from_slice(data);
            let len = (data.len() + 1) & !1;
            self.inner.program(addr, &self.staging[..len])
        }
    }

    #[test]
    fn sectors_are_programmed_whole_so_no_stale_byte_is_written() {
        use crate::flash::{rewrite_sector, update_sector, update_sector_data};
        let mut flash = KernelLikeFlash {
            inner: PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap(),
            staging: vec![0; SECTOR_SIZE + 1],
            lengths: Vec::new(),
        };
        let addr = FLASH_TOP + 0x30000;
        // A sector whose last byte is 0xff after a sector whose last byte is not, as in a .pex that once
        // got a stale byte at the end of a sector.
        let first = vec![0xe1u8; SECTOR_SIZE];
        let mut second = vec![0x6cu8; SECTOR_SIZE];
        second[SECTOR_SIZE - 1] = 0xff;
        update_sector(&mut flash, addr, &first).unwrap();
        update_sector(&mut flash, addr + SECTOR_SIZE as u32, &second).unwrap();
        let mut buf = vec![0u8; SECTOR_SIZE];
        flash.read(addr + SECTOR_SIZE as u32, &mut buf).unwrap();
        assert_eq!(buf, second);
        // short data with an odd length, with and without trailing 0xff
        let third = addr + 2 * SECTOR_SIZE as u32;
        update_sector_data(&mut flash, third, &[1, 2, 3]).unwrap();
        rewrite_sector(&mut flash, third, &[4, 5, 0xff]).unwrap();
        flash.read(third, &mut buf[..4]).unwrap();
        assert_eq!(buf[..4], [4, 5, 0xff, 0xff]);
        assert!(
            flash.lengths.iter().all(|&n| n == SECTOR_SIZE),
            "{:?}",
            flash.lengths
        );
    }

    #[test]
    fn update_sector_pads_with_ff_and_skips_erase() {
        use crate::flash::{SectorUpdate, update_sector};
        let mut pfi = PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap();
        let addr = FLASH_TOP + 0x30000;
        assert_eq!(
            update_sector(&mut pfi, addr, &[1, 2, 3]).unwrap(),
            SectorUpdate::Programmed
        );
        let mut buf = [0u8; 8];
        pfi.read(addr, &mut buf).unwrap();
        assert_eq!(buf, [1, 2, 3, 0xff, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(
            update_sector(&mut pfi, addr, &[1, 2, 3]).unwrap(),
            SectorUpdate::Unchanged
        );
        assert_eq!(
            update_sector(&mut pfi, addr, &[4]).unwrap(),
            SectorUpdate::ErasedAndProgrammed
        );
        pfi.read(addr, &mut buf).unwrap();
        assert_eq!(buf, [4, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        assert!(update_sector(&mut pfi, addr + 1, &[0]).is_err());
        assert!(update_sector(&mut pfi, FLASH_TOP + (512 << 10), &[0]).is_err());
    }

    #[test]
    fn program_only_clears_bits() {
        let mut pfi = PfiImage::from_all_bin(&fake_all_bin(), FlashSize::K512).unwrap();
        let addr = FLASH_TOP + 0x30000;
        pfi.program(addr, &[0x0f]).unwrap();
        pfi.program(addr, &[0xf3]).unwrap();
        let mut b = [0u8; 1];
        pfi.read(addr, &mut b).unwrap();
        assert_eq!(b[0], 0x03);
        assert!(pfi.program(addr + 4095, &[0, 0]).is_err());
    }
}
