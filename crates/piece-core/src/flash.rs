use crate::{Error, Result, SystemInfo};

/// Start address of the flash ROM in the S1C33209 address space.
pub const FLASH_TOP: u32 = 0x00c0_0000;

/// Unit of erasing and programming (a sector of the SST39VF400A / 39VF160). PFFS sectors have the same size.
pub const SECTOR_SIZE: usize = 4096;

/// Number of sectors needed to store `len` bytes.
pub fn sector_count(len: usize) -> usize {
    len.div_ceil(SECTOR_SIZE)
}

/// Access to the flash memory as needed by the PFFS.
///
/// A PFI file maps this onto an in-memory buffer, a real device onto commands sent over USB.
/// The flash of a real device (SST39VF400A / 39VF160) endures only about 100,000 erase cycles per sector,
/// so sectors should be rewritten through [`update_sector`], which avoids unnecessary erases.
pub trait Flash {
    /// SYSTEMINFO of this flash (including the PFFS range).
    fn sysinfo(&self) -> &SystemInfo;

    /// Read `buf.len()` bytes starting at `addr`.
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()>;

    /// Erase the sector at `addr` (sector-aligned); every byte becomes 0xff.
    fn erase_sector(&mut self, addr: u32) -> Result<()>;

    /// Program `data` into an erased area. The data must fit within one sector.
    /// This is NOR flash: programming can only turn bits from 1 to 0.
    fn program(&mut self, addr: u32, data: &[u8]) -> Result<()>;

    /// Called before a series of changes. A real device stops the running application here.
    fn begin_update(&mut self) -> Result<()> {
        Ok(())
    }

    /// Called after a series of changes (also on failure). A real device restarts the application here.
    fn end_update(&mut self) -> Result<()> {
        Ok(())
    }
}

impl<F: Flash + ?Sized> Flash for &mut F {
    fn sysinfo(&self) -> &SystemInfo {
        (**self).sysinfo()
    }
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
        (**self).read(addr, buf)
    }
    fn erase_sector(&mut self, addr: u32) -> Result<()> {
        (**self).erase_sector(addr)
    }
    fn program(&mut self, addr: u32, data: &[u8]) -> Result<()> {
        (**self).program(addr, data)
    }
    fn begin_update(&mut self) -> Result<()> {
        (**self).begin_update()
    }
    fn end_update(&mut self) -> Result<()> {
        (**self).end_update()
    }
}

/// What [`update_sector`] actually did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorUpdate {
    /// The sector already had the same contents, so nothing was done.
    Unchanged,
    /// The sector was already erased, so it was programmed without erasing.
    Programmed,
    /// The sector was erased and then programmed.
    ErasedAndProgrammed,
}

/// Counts of sector rewrites.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WearStats {
    /// Sectors erased.
    pub erased: usize,
    /// Sectors programmed without erasing.
    pub programmed_only: usize,
    /// Sectors left alone because their contents were already the same.
    pub unchanged: usize,
}

impl WearStats {
    pub fn record(&mut self, u: SectorUpdate) {
        match u {
            SectorUpdate::Unchanged => self.unchanged += 1,
            SectorUpdate::Programmed => self.programmed_only += 1,
            SectorUpdate::ErasedAndProgrammed => self.erased += 1,
        }
    }
}

/// Rewrite the sector at `addr` (sector-aligned) so that it starts with `data` and the rest is 0xff.
///
/// The current contents are read first; nothing is done if they are the same. If every byte is 0xff (erased), the erase is skipped.
/// Use this when the whole sector is meaningful, as with the master block.
pub fn update_sector<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<SectorUpdate> {
    update(flash, addr, data, true)
}

/// Make the sector at `addr` (sector-aligned) start with `data`. What follows `data` does not matter.
///
/// Use this when nothing beyond the size is ever read, as with the last sector of a file.
/// Nothing is done if the sector already starts with `data`, and the erase is skipped if that part is already erased.
pub fn update_sector_data<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<SectorUpdate> {
    update(flash, addr, data, false)
}

/// Erase the sector at `addr` (sector-aligned) and program `data` into it, even when it already holds the
/// same contents. This wears the flash: use it only when asked to rewrite on purpose.
pub fn rewrite_sector<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<SectorUpdate> {
    if addr.wrapping_sub(FLASH_TOP) as usize % SECTOR_SIZE != 0 {
        return Err(Error::Unaligned(addr));
    }
    if data.len() > SECTOR_SIZE {
        return Err(Error::SectorOverflow(data.len()));
    }
    flash.erase_sector(addr)?;
    program_sector(flash, addr, data)?;
    Ok(SectorUpdate::ErasedAndProgrammed)
}

/// Program the whole sector at `addr`: `data` followed by 0xff up to the end of the sector.
///
/// Always programming one whole sector keeps the length even, as the kernel's pceFlashWrite needs (it
/// programs halfwords and rounds an odd length up past the end of the data). Programming 0xff leaves a
/// byte unchanged, so the padding is harmless even where the rest of the sector was not erased.
fn program_sector<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<()> {
    let mut buf = vec![0xff; SECTOR_SIZE];
    buf[..data.len()].copy_from_slice(data);
    flash.program(addr, &buf)
}

fn update<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8], exact: bool) -> Result<SectorUpdate> {
    if addr.wrapping_sub(FLASH_TOP) as usize % SECTOR_SIZE != 0 {
        return Err(Error::Unaligned(addr));
    }
    if data.len() > SECTOR_SIZE {
        return Err(Error::SectorOverflow(data.len()));
    }
    let mut current = vec![0u8; if exact { SECTOR_SIZE } else { data.len() }];
    flash.read(addr, &mut current)?;
    let (head, tail) = current.split_at(data.len());
    let tail_ok = tail.iter().all(|&b| b == 0xff);
    if head == data && tail_ok {
        return Ok(SectorUpdate::Unchanged);
    }
    let blank = tail_ok && head.iter().all(|&b| b == 0xff);
    if !blank {
        flash.erase_sector(addr)?;
    }
    program_sector(flash, addr, data)?;
    Ok(if blank {
        SectorUpdate::Programmed
    } else {
        SectorUpdate::ErasedAndProgrammed
    })
}
