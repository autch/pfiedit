// Portions of this file are derived from the P/ECE SDK (sysdev/pcekn/file.c, tools/isd/isdsub.c and include/piece.h),
// Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc., and are redistributed under the
// terms described in LICENSE-PIECE-SDK.md. AQUAPLUS is not responsible for this software.
// The remaining parts are under the MIT License.

//! PFFS (P/ECE Flash File System).
//!
//! The first sector of the PFFS (`pffs_top`) is the master block, holding a signature, 96 directory entries and 496 FAT entries.
//! A sector is 4096 bytes. FAT indices are sector numbers counted from the start of the PFFS; 0 is the master block itself.
//! There are no subdirectories, and file names must match `[0-9a-z_]{1,8}(\.[0-9a-z_]{1,3})?`.
//!
//! The on-flash format follows the P/ECE kernel (`sysdev/pcekn/file.c`) and isd (`isdsub.c`).
//! To limit flash wear, changes are grouped into batches that write the master block once at the end,
//! and sectors are compared before they are rewritten (see [`Pffs::batch`] and [`OverwritePolicy`]).

use std::collections::HashSet;

use crate::flash::{WearStats, rewrite_sector, update_sector, update_sector_data};
use crate::{Error, Flash, Result, SECTOR_SIZE, sector_count};

pub const MAX_DIR: usize = 96;
pub const MAX_FAT: usize = 496;

/// Free sector.
pub const FAT_FREE: u16 = 0xffff;
/// End of a chain.
pub const FAT_END: u16 = 0xeeee;
/// Outside the PFFS (the unusable tail of the FAT, e.g. on 512 KiB units).
pub const FAT_INVALID: u16 = 0xdddd;
/// Reserved for the system (the master block).
pub const FAT_SYSTEM: u16 = 0xcccc;

/// Signature of the master block.
pub const PFFS_SIGNATURE: &[u8] = b"PFFS Master Block";

const MARK_LEN: usize = 32;
const DIR_LEN: usize = 32;
const NAME_LEN: usize = 24;
const _: () = assert!(MARK_LEN + DIR_LEN * MAX_DIR + 2 * MAX_FAT == SECTOR_SIZE);

/// A directory entry (32 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirEntry {
    pub name: [u8; NAME_LEN],
    pub attr: u8,
    pub resv: u8,
    /// First sector of the file (`FAT_END` for an empty file).
    pub chain: u16,
    pub size: u32,
}

impl DirEntry {
    const EMPTY: DirEntry = DirEntry {
        name: [0xff; NAME_LEN],
        attr: 0xff,
        resv: 0xff,
        chain: 0xffff,
        size: 0xffff_ffff,
    };

    /// Whether the entry is in use (the first byte of the name is neither 0 nor 0xff).
    pub fn is_used(&self) -> bool {
        !matches!(self.name[0], 0 | 0xff)
    }

    /// The name up to the first NUL.
    pub fn name_str(&self) -> String {
        let end = self.name.iter().position(|&c| c == 0).unwrap_or(NAME_LEN);
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }

    fn from_bytes(b: &[u8]) -> Self {
        DirEntry {
            name: b[0..24].try_into().unwrap(),
            attr: b[24],
            resv: b[25],
            chain: u16::from_le_bytes([b[26], b[27]]),
            size: u32::from_le_bytes(b[28..32].try_into().unwrap()),
        }
    }

    fn write_to(&self, b: &mut [u8]) {
        b[0..24].copy_from_slice(&self.name);
        b[24] = self.attr;
        b[25] = self.resv;
        b[26..28].copy_from_slice(&self.chain.to_le_bytes());
        b[28..32].copy_from_slice(&self.size.to_le_bytes());
    }
}

/// The master block (4096 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterBlock {
    pub mark_ptr: u32,
    pub mark_resv: u32,
    pub signature: [u8; 24],
    pub dir: [DirEntry; MAX_DIR],
    pub fat: [u16; MAX_FAT],
}

impl MasterBlock {
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < SECTOR_SIZE {
            return Err(Error::Truncated {
                what: "master block",
                len: b.len(),
            });
        }
        let mut dir = [DirEntry::EMPTY; MAX_DIR];
        for (i, d) in dir.iter_mut().enumerate() {
            let o = MARK_LEN + i * DIR_LEN;
            *d = DirEntry::from_bytes(&b[o..o + DIR_LEN]);
        }
        let mut fat = [FAT_FREE; MAX_FAT];
        let fat_top = MARK_LEN + DIR_LEN * MAX_DIR;
        for (i, f) in fat.iter_mut().enumerate() {
            let o = fat_top + i * 2;
            *f = u16::from_le_bytes([b[o], b[o + 1]]);
        }
        Ok(MasterBlock {
            mark_ptr: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            mark_resv: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            signature: b[8..32].try_into().unwrap(),
            dir,
            fat,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; SECTOR_SIZE];
        b[0..4].copy_from_slice(&self.mark_ptr.to_le_bytes());
        b[4..8].copy_from_slice(&self.mark_resv.to_le_bytes());
        b[8..32].copy_from_slice(&self.signature);
        for (i, d) in self.dir.iter().enumerate() {
            let o = MARK_LEN + i * DIR_LEN;
            d.write_to(&mut b[o..o + DIR_LEN]);
        }
        let fat_top = MARK_LEN + DIR_LEN * MAX_DIR;
        for (i, f) in self.fat.iter().enumerate() {
            let o = fat_top + i * 2;
            b[o..o + 2].copy_from_slice(&f.to_le_bytes());
        }
        b
    }

    /// A freshly formatted master block (the same contents as `ismPFFSInit` in isd).
    pub fn formatted(pffs_top: u32, max_fat: usize) -> Self {
        let mut signature = [0u8; 24];
        signature[..PFFS_SIGNATURE.len()].copy_from_slice(PFFS_SIGNATURE);
        let mut fat = [FAT_FREE; MAX_FAT];
        fat[0] = FAT_SYSTEM;
        for f in fat.iter_mut().skip(max_fat) {
            *f = FAT_INVALID;
        }
        MasterBlock {
            mark_ptr: pffs_top + 4,
            mark_resv: 0xffff_ffff,
            signature,
            dir: [DirEntry::EMPTY; MAX_DIR],
            fat,
        }
    }

    pub fn has_signature(&self) -> bool {
        self.signature.starts_with(PFFS_SIGNATURE)
    }
}

/// One entry of a file listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Position in the directory (0-95).
    pub index: usize,
    pub name: String,
    pub attr: u8,
    pub size: u32,
    pub chain: u16,
}

/// How serious a problem found by the check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// An inconsistency that does not affect reading or writing.
    Warning,
    /// An inconsistency that makes a file unreadable, or could let a write damage other files.
    Error,
    /// Not an inconsistency, but something that matters to some applications: a file whose sectors are not
    /// consecutive. Applications that read a file through a pointer to its first sector need consecutive sectors.
    Notice,
}

/// A problem found by [`Pffs::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
}

impl Problem {
    fn warning(message: String) -> Self {
        Problem {
            severity: Severity::Warning,
            message,
        }
    }
    fn error(message: String) -> Self {
        Problem {
            severity: Severity::Error,
            message,
        }
    }
    fn notice(message: String) -> Self {
        Problem {
            severity: Severity::Notice,
            message,
        }
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
            Severity::Notice => "notice",
        };
        write!(f, "{tag}: {}", self.message)
    }
}

/// Why a file name is not allowed on the PFFS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the name is empty")]
    EmptyBase,
    #[error("the base name must be at most 8 characters")]
    BaseTooLong,
    #[error("the extension is empty")]
    EmptyExt,
    #[error("the extension must be at most 3 characters")]
    ExtTooLong,
    #[error("only lowercase letters, digits and '_' are allowed")]
    BadChar,
}

/// Validate a file name (the same rules as `check_fname` in the kernel).
pub fn validate_name(name: &str) -> Result<(), NameError> {
    let ok = |c: u8| c.is_ascii_digit() || c.is_ascii_lowercase() || c == b'_';
    let (base, ext) = match name.split_once('.') {
        Some((b, e)) => (b, Some(e)),
        None => (name, None),
    };
    if base.is_empty() {
        return Err(NameError::EmptyBase);
    }
    if !base.bytes().all(ok) {
        return Err(NameError::BadChar);
    }
    if base.len() > 8 {
        return Err(NameError::BaseTooLong);
    }
    if let Some(ext) = ext {
        if ext.is_empty() {
            return Err(NameError::EmptyExt);
        }
        if !ext.bytes().all(ok) {
            return Err(NameError::BadChar);
        }
        if ext.len() > 3 {
            return Err(NameError::ExtTooLong);
        }
    }
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    validate_name(name).map_err(|reason| Error::BadName {
        name: name.to_string(),
        reason,
    })
}

/// Suggest a valid PFFS name for a PC file name (uppercase letters are lowercased, invalid characters become '_').
pub fn suggest_name(host_name: &str) -> Option<String> {
    let fix = |s: &str, max: usize| -> String {
        s.chars()
            .map(|c| c.to_ascii_lowercase())
            .map(|c| {
                if c.is_ascii_digit() || c.is_ascii_lowercase() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(max)
            .collect()
    };
    let (base, ext) = match host_name.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() => (b, Some(e)),
        _ => (host_name, None),
    };
    let mut name = fix(base, 8);
    if name.is_empty() {
        return None;
    }
    if let Some(ext) = ext.map(|e| fix(e, 3)).filter(|e| !e.is_empty()) {
        name.push('.');
        name.push_str(&ext);
    }
    validate_name(&name).ok().map(|_| name)
}

impl MasterBlock {
    fn find_index(&self, name: &str) -> Option<usize> {
        self.dir.iter().position(|d| d.is_used() && d.name_str() == name)
    }

    fn files(&self) -> Vec<FileEntry> {
        self.dir
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_used())
            .map(|(index, d)| FileEntry {
                index,
                name: d.name_str(),
                attr: d.attr,
                size: d.size,
                chain: d.chain,
            })
            .collect()
    }

    fn free_sectors(&self, max_fat: usize) -> usize {
        self.fat[..max_fat].iter().filter(|&&f| f == FAT_FREE).count()
    }

    fn free_entries(&self) -> usize {
        self.dir.iter().filter(|d| !d.is_used()).count()
    }

    /// Follow the chain for as many sectors as the file size needs. Out-of-range sectors and loops are errors.
    fn chain_of(&self, d: &DirEntry, sectors_needed: usize, max_fat: usize) -> Result<Vec<u16>> {
        let broken = |detail: String| Error::BrokenChain {
            name: d.name_str(),
            detail,
        };
        let mut out = Vec::with_capacity(sectors_needed);
        let mut seen = HashSet::new();
        let mut s = d.chain;
        for _ in 0..sectors_needed {
            if s as usize >= max_fat || s == 0 {
                return Err(broken(format!("sector number 0x{s:04x} is out of range")));
            }
            if !seen.insert(s) {
                return Err(broken(format!("chain loops at sector {s}")));
            }
            out.push(s);
            s = self.fat[s as usize];
        }
        Ok(out)
    }

    /// Follow the chain up to its end in order to free it (returns what could be followed if it is broken).
    fn chain_lenient(&self, d: &DirEntry, max_fat: usize) -> Vec<u16> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut s = d.chain;
        while (s as usize) < max_fat && s != 0 && seen.insert(s) {
            out.push(s);
            s = self.fat[s as usize];
        }
        out
    }
}

fn entry_name(name: &str) -> [u8; NAME_LEN] {
    let mut n = [0u8; NAME_LEN];
    n[..name.len()].copy_from_slice(name.as_bytes());
    n
}

/// How to overwrite an existing file that keeps the same number of sectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverwritePolicy {
    /// Rewrite only the sectors whose contents changed, in place. This rewrites the fewest sectors,
    /// and if the size is unchanged the master block is not rewritten either.
    /// If interrupted, the file may end up with a mix of old and new contents (other files are not affected).
    #[default]
    InPlace,
    /// Always write to free sectors first, then switch over in the master block.
    /// The old file survives an interruption, but every sector of the file is rewritten.
    CopyOnWrite,
}

/// Free and needed sectors and directory entries for a planned write (see [`Pffs::check_fit`]). The free
/// counts include what replaced files give back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub free_sectors: usize,
    pub free_entries: usize,
    pub needed_sectors: usize,
    pub needed_entries: usize,
}

impl std::fmt::Display for Space {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} sectors needed, {} free; {} directory entries needed, {} free",
            self.needed_sectors, self.free_sectors, self.needed_entries, self.free_entries
        )
    }
}

/// The PFFS on a flash.
///
/// All changes go through [`Pffs::batch`], which writes the master block only once, at the end of the batch.
/// The master block has a fixed location and the same sector is erased on every change,
/// so operations on several files should be grouped into one batch.
pub struct Pffs<F: Flash> {
    flash: F,
    msb: MasterBlock,
    top: u32,
    max_fat: usize,
    policy: OverwritePolicy,
    stats: WearStats,
}

impl<F: Flash> Pffs<F> {
    /// Open by reading the master block.
    pub fn open(mut flash: F) -> Result<Self> {
        let (top, max_fat) = Self::geometry(&flash)?;
        let msb = Self::read_msb(&mut flash, top)?;
        if !msb.has_signature() {
            return Err(Error::NotFormatted);
        }
        Ok(Self::new(flash, msb, top, max_fat))
    }

    fn new(flash: F, msb: MasterBlock, top: u32, max_fat: usize) -> Self {
        Pffs {
            flash,
            msb,
            top,
            max_fat,
            policy: OverwritePolicy::default(),
            stats: WearStats::default(),
        }
    }

    /// Format the PFFS (all files are lost). Nothing is written if it is already empty.
    pub fn format(mut flash: F) -> Result<Self> {
        let (top, max_fat) = Self::geometry(&flash)?;
        let msb = MasterBlock::formatted(top, max_fat);
        flash.begin_update()?;
        let r = update_sector(&mut flash, top, &msb.to_bytes());
        let e = flash.end_update();
        let u = r?;
        e?;
        let mut p = Self::new(flash, msb, top, max_fat);
        p.stats.record(u);
        Ok(p)
    }

    fn geometry(flash: &F) -> Result<(u32, usize)> {
        let si = flash.sysinfo();
        si.validate()?;
        let max_fat = (((si.pffs_end - si.pffs_top) as usize) / SECTOR_SIZE).min(MAX_FAT);
        Ok((si.pffs_top, max_fat))
    }

    fn read_msb(flash: &mut F, top: u32) -> Result<MasterBlock> {
        let mut buf = vec![0u8; SECTOR_SIZE];
        flash.read(top, &mut buf)?;
        MasterBlock::from_bytes(&buf)
    }

    /// Read the master block again (e.g. after the device changed it).
    pub fn reload(&mut self) -> Result<()> {
        let msb = Self::read_msb(&mut self.flash, self.top)?;
        if !msb.has_signature() {
            return Err(Error::NotFormatted);
        }
        self.msb = msb;
        Ok(())
    }

    pub fn flash(&self) -> &F {
        &self.flash
    }

    pub fn flash_mut(&mut self) -> &mut F {
        &mut self.flash
    }

    pub fn into_inner(self) -> F {
        self.flash
    }

    pub fn master_block(&self) -> &MasterBlock {
        &self.msb
    }

    pub fn overwrite_policy(&self) -> OverwritePolicy {
        self.policy
    }

    pub fn set_overwrite_policy(&mut self, policy: OverwritePolicy) {
        self.policy = policy;
    }

    /// Counts of the sector rewrites performed so far.
    pub fn wear_stats(&self) -> WearStats {
        self.stats
    }

    /// Number of FAT entries within the PFFS range (including the master block).
    pub fn max_fat(&self) -> usize {
        self.max_fat
    }

    pub fn files(&self) -> Vec<FileEntry> {
        self.msb.files()
    }

    pub fn find(&self, name: &str) -> Option<FileEntry> {
        self.files().into_iter().find(|f| f.name == name)
    }

    pub fn free_sectors(&self) -> usize {
        self.msb.free_sectors(self.max_fat)
    }

    /// Number of unused directory entries (out of [`MAX_DIR`]).
    pub fn free_entries(&self) -> usize {
        self.msb.free_entries()
    }

    /// Check whether files of these sizes can be written (replacing files with the same name) before writing
    /// anything, so that a batch that would run out of sectors or directory entries halfway does not wear
    /// the flash for nothing. Each file takes whole 4 KiB sectors, so the byte count alone can be misleading.
    pub fn check_fit<'a>(&self, files: impl IntoIterator<Item = (&'a str, usize)>) -> Result<Space> {
        let mut last: Vec<(&str, usize)> = Vec::new();
        for (name, len) in files {
            match last.iter_mut().find(|(n, _)| *n == name) {
                Some(e) => e.1 = len,
                None => last.push((name, len)),
            }
        }
        let mut space = Space {
            free_sectors: self.free_sectors(),
            free_entries: self.free_entries(),
            needed_sectors: 0,
            needed_entries: 0,
        };
        for (name, len) in last {
            space.needed_sectors += sector_count(len);
            match self.msb.find_index(name) {
                Some(i) => space.free_sectors += self.msb.chain_lenient(&self.msb.dir[i], self.max_fat).len(),
                None => space.needed_entries += 1,
            }
        }
        if space.needed_entries > space.free_entries || space.needed_sectors > space.free_sectors {
            return Err(Error::WontFit(space));
        }
        Ok(space)
    }

    /// Total number of sectors available for files (excluding system and out-of-range sectors).
    pub fn capacity_sectors(&self) -> usize {
        self.msb.fat[..self.max_fat]
            .iter()
            .filter(|&&f| f != FAT_SYSTEM && f != FAT_INVALID)
            .count()
    }

    fn sector_addr(&self, sector: u16) -> Result<u32> {
        let s = sector as usize;
        if s == 0 || s >= self.max_fat {
            return Err(Error::OutsidePffs(
                self.top.wrapping_add((s * SECTOR_SIZE) as u32),
            ));
        }
        Ok(self.top + (s * SECTOR_SIZE) as u32)
    }

    fn chain_of(&self, d: &DirEntry, sectors_needed: usize) -> Result<Vec<u16>> {
        self.msb.chain_of(d, sectors_needed, self.max_fat)
    }

    pub fn read_file(&mut self, name: &str) -> Result<Vec<u8>> {
        self.read_file_head(name, usize::MAX)
    }

    /// Read up to `max_len` bytes from the beginning of a file (e.g. just the header of a .pex).
    pub fn read_file_head(&mut self, name: &str, max_len: usize) -> Result<Vec<u8>> {
        let idx = self
            .msb
            .find_index(name)
            .ok_or_else(|| Error::FileNotFound(name.to_string()))?;
        let d = self.msb.dir[idx];
        self.read_entry(&self.msb.clone(), &d, max_len)
    }

    fn read_entry(&mut self, msb: &MasterBlock, d: &DirEntry, max_len: usize) -> Result<Vec<u8>> {
        let len = (d.size as usize).min(max_len);
        let sectors = msb.chain_of(d, sector_count(len), self.max_fat)?;
        let mut out = vec![0u8; len];
        for (chunk, &s) in out.chunks_mut(SECTOR_SIZE).zip(&sectors) {
            let addr = self.sector_addr(s)?;
            self.flash.read(addr, chunk)?;
        }
        Ok(out)
    }

    /// Write a sector of a file. With `force`, the sector is erased and programmed even if it already
    /// holds `data`.
    fn write_sector(&mut self, sector: u16, data: &[u8], force: bool) -> Result<()> {
        let addr = self.sector_addr(sector)?;
        // Nothing beyond the file size is ever read, so the rest of the last sector does not matter.
        let u = if force {
            rewrite_sector(&mut self.flash, addr, data)?
        } else {
            update_sector_data(&mut self.flash, addr, data)?
        };
        self.stats.record(u);
        Ok(())
    }

    /// Perform a series of changes together. The master block is written only once at the end, and only if it changed.
    ///
    /// If an operation fails, the operations that succeeded before it are still applied before the error is returned.
    pub fn batch<T>(&mut self, f: impl FnOnce(&mut Batch<'_, F>) -> Result<T>) -> Result<T> {
        self.flash.begin_update()?;
        let mut b = Batch {
            work: self.msb.clone(),
            pffs: self,
        };
        let r = f(&mut b);
        let work = b.work;
        let c = if work != self.msb {
            update_sector(&mut self.flash, self.top, &work.to_bytes()).map(|u| {
                self.stats.record(u);
                self.msb = work;
            })
        } else {
            Ok(())
        };
        let e = self.flash.end_update();
        let v = r?;
        c?;
        e?;
        Ok(v)
    }

    /// Write a file, replacing an existing file with the same name. Returns `false` if the file already
    /// had the same contents and nothing was written.
    pub fn write_file(&mut self, name: &str, data: &[u8]) -> Result<bool> {
        self.batch(|b| b.write_file(name, data))
    }

    pub fn delete_file(&mut self, name: &str) -> Result<()> {
        self.batch(|b| b.delete_file(name))
    }

    pub fn rename_file(&mut self, old: &str, new: &str) -> Result<()> {
        self.batch(|b| b.rename_file(old, new))
    }

    /// Check the consistency and list the problems found (empty if there are none).
    pub fn check(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut owner: Vec<Option<usize>> = vec![None; self.max_fat];
        for (i, d) in self.msb.dir.iter().enumerate().filter(|(_, d)| d.is_used()) {
            let name = d.name_str();
            if let Err(e) = validate_name(&name) {
                problems.push(Problem::warning(format!("{name}: invalid file name ({e})")));
            }
            let needed = sector_count(d.size as usize);
            match self.chain_of(d, needed) {
                Err(e) => problems.push(Problem::error(e.to_string())),
                Ok(chain) => {
                    for &s in &chain {
                        match owner[s as usize] {
                            Some(j) => problems.push(Problem::error(format!(
                                "{name}: sector {s} is also used by {}",
                                self.msb.dir[j].name_str()
                            ))),
                            None => owner[s as usize] = Some(i),
                        }
                    }
                    let parts = fragments(&chain);
                    if parts > 1 {
                        problems.push(Problem::notice(format!(
                            "{name}: not in consecutive sectors ({parts} parts); applications that need \
                             consecutive sectors cannot use it"
                        )));
                    }
                    let last = chain.last().map(|&s| self.msb.fat[s as usize]).unwrap_or(d.chain);
                    // The kernel reads by size, so a wrong terminator value does not affect reading.
                    if last != FAT_END {
                        problems.push(Problem::warning(format!(
                            "{name}: chain does not end with the terminator 0x{FAT_END:04x} (found 0x{last:04x})"
                        )));
                    }
                }
            }
        }
        for (s, (&f, o)) in self.msb.fat[..self.max_fat]
            .iter()
            .zip(&owner)
            .enumerate()
            .skip(1)
        {
            if f != FAT_FREE && f != FAT_INVALID && f != FAT_SYSTEM && o.is_none() {
                problems.push(Problem::warning(format!(
                    "sector {s} is marked as used but belongs to no file"
                )));
            }
        }
        problems
    }
}

/// Operations inside [`Pffs::batch`]. Directory and FAT changes are collected in a working copy
/// and written to the master block together at the end of the batch.
pub struct Batch<'a, F: Flash> {
    pffs: &'a mut Pffs<F>,
    work: MasterBlock,
}

impl<F: Flash> Batch<'_, F> {
    /// File listing including the changes made in this batch.
    pub fn files(&self) -> Vec<FileEntry> {
        self.work.files()
    }

    pub fn free_sectors(&self) -> usize {
        self.work.free_sectors(self.pffs.max_fat)
    }

    /// Write a file, replacing an existing file with the same name. Nothing is done if the contents are the
    /// same: then `false` is returned.
    pub fn write_file(&mut self, name: &str, data: &[u8]) -> Result<bool> {
        self.write_file_with(name, data, false)
    }

    /// Like [`Batch::write_file`], but every sector of the file is erased and programmed again even where it
    /// already holds the same contents, e.g. to repair a file that was programmed wrongly. This wears the
    /// flash: use it only when asked to.
    pub fn rewrite_file(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.write_file_with(name, data, true).map(drop)
    }

    fn write_file_with(&mut self, name: &str, data: &[u8], force: bool) -> Result<bool> {
        check_name(name)?;
        let max_fat = self.pffs.max_fat;
        let needed = sector_count(data.len());
        let size = u32::try_from(data.len()).map_err(|_| Error::NoSpace {
            needed,
            free: self.free_sectors(),
        })?;
        let existing = self.work.find_index(name);

        if let Some(idx) = existing {
            let d = self.work.dir[idx];
            // Do not rewrite anything if the contents are the same.
            if !force
                && d.size == size
                && self
                    .pffs
                    .read_entry(&self.work.clone(), &d, usize::MAX)
                    .ok()
                    .as_deref()
                    == Some(data)
            {
                return Ok(false);
            }
            // With the same number of sectors, rewrite only the changed sectors in place.
            let old_needed = sector_count(d.size as usize);
            if self.pffs.policy == OverwritePolicy::InPlace
                && old_needed == needed
                && let Ok(chain) = self.work.chain_of(&d, needed, max_fat)
            {
                for (chunk, &s) in data.chunks(SECTOR_SIZE).zip(&chain) {
                    self.pffs.write_sector(s, chunk, force)?;
                }
                // Free any excess sectors of an over-long chain and fix the terminator.
                for s in self.work.chain_lenient(&d, max_fat) {
                    if !chain.contains(&s) {
                        self.work.fat[s as usize] = FAT_FREE;
                    }
                }
                if let Some(&last) = chain.last() {
                    self.work.fat[last as usize] = FAT_END;
                }
                self.work.dir[idx].size = size;
                return Ok(true);
            }
        }

        let old_sectors = existing
            .map(|i| self.work.chain_lenient(&self.work.dir[i], max_fat))
            .unwrap_or_default();
        let slot = match existing {
            Some(i) => i,
            None => self
                .work
                .dir
                .iter()
                .position(|d| d.name[0] == 0xff)
                .or_else(|| self.work.dir.iter().position(|d| d.name[0] == 0))
                .ok_or(Error::DirectoryFull(MAX_DIR))?,
        };

        // Sectors freed by changes not yet written to the master block (deleted or replaced in this batch) are used
        // only as a last resort, so that an interrupted batch does not damage the original files.
        let committed = &self.pffs.msb.fat;
        let free_now = |s: u16| self.work.fat[s as usize] == FAT_FREE;
        // A file in consecutive sectors is preferred: some applications read a file through a pointer to its
        // first sector. Among the safe sectors, the shortest free run that fits is taken, so that long runs stay
        // for long files; only when no run fits are the sectors spread.
        let safe = |s: u16| free_now(s) && committed[s as usize] == FAT_FREE;
        let usable = |s: u16| free_now(s) || old_sectors.contains(&s);
        let mut sectors = consecutive_run(max_fat, needed, safe)
            .unwrap_or_else(|| (1..max_fat as u16).filter(|&s| safe(s)).take(needed).collect());
        if sectors.len() < needed {
            sectors = consecutive_run(max_fat, needed, usable).unwrap_or_else(|| {
                let mut v = sectors;
                v.extend(
                    (1..max_fat as u16)
                        .filter(|&s| free_now(s) && committed[s as usize] != FAT_FREE)
                        .chain(old_sectors.iter().copied())
                        .take(needed - v.len()),
                );
                v
            });
        }
        if sectors.len() < needed {
            return Err(Error::NoSpace {
                needed,
                free: self.free_sectors() + old_sectors.len(),
            });
        }

        for (chunk, &s) in data.chunks(SECTOR_SIZE).zip(&sectors) {
            self.pffs.write_sector(s, chunk, force)?;
        }

        for &s in &old_sectors {
            self.work.fat[s as usize] = FAT_FREE;
        }
        for (i, &s) in sectors.iter().enumerate() {
            self.work.fat[s as usize] = sectors.get(i + 1).copied().unwrap_or(FAT_END);
        }
        self.work.dir[slot] = DirEntry {
            name: entry_name(name),
            attr: 0,
            resv: 0,
            chain: sectors.first().copied().unwrap_or(FAT_END),
            size,
        };
        Ok(true)
    }

    pub fn delete_file(&mut self, name: &str) -> Result<()> {
        let idx = self
            .work
            .find_index(name)
            .ok_or_else(|| Error::FileNotFound(name.to_string()))?;
        for s in self.work.chain_lenient(&self.work.dir[idx], self.pffs.max_fat) {
            self.work.fat[s as usize] = FAT_FREE;
        }
        self.work.dir[idx] = DirEntry::EMPTY;
        Ok(())
    }

    pub fn rename_file(&mut self, old: &str, new: &str) -> Result<()> {
        check_name(new)?;
        let idx = self
            .work
            .find_index(old)
            .ok_or_else(|| Error::FileNotFound(old.to_string()))?;
        if old == new {
            return Ok(());
        }
        if self.work.find_index(new).is_some() {
            return Err(Error::FileExists(new.to_string()));
        }
        self.work.dir[idx].name = entry_name(new);
        Ok(())
    }
}

/// Number of runs of consecutive sectors in a chain (1 for a file in consecutive sectors, 0 for an empty file).
fn fragments(chain: &[u16]) -> usize {
    if chain.is_empty() {
        return 0;
    }
    1 + chain.windows(2).filter(|w| w[1] != w[0] + 1).count()
}

/// The shortest run of `needed` or more consecutive sectors for which `free` holds (the lowest such run
/// among equals), cut to `needed` sectors. `None` if there is no such run, or if nothing is needed.
fn consecutive_run(max_fat: usize, needed: usize, free: impl Fn(u16) -> bool) -> Option<Vec<u16>> {
    if needed == 0 {
        return None;
    }
    let mut best: Option<(usize, usize)> = None; // (start, length)
    let mut start = None;
    for s in 1..=max_fat {
        let is_free = s < max_fat && free(s as u16);
        match (is_free, start) {
            (true, None) => start = Some(s),
            (false, Some(b)) => {
                let len = s - b;
                if len >= needed && best.is_none_or(|(_, l)| len < l) {
                    best = Some((b, len));
                }
                start = None;
            }
            _ => {}
        }
    }
    best.map(|(b, _)| (b..b + needed).map(|s| s as u16).collect())
}

/// What [`defragment`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Defragmented {
    /// Files that were moved.
    pub files_moved: usize,
    /// Files that were not in consecutive sectors before.
    pub files_fragmented: usize,
    /// Free sectors, now all after the files.
    pub free_sectors: usize,
}

/// Defragment the PFFS of a PFI image: every file is put in consecutive sectors and the files are packed
/// from the start of the PFFS, in the order of their first sectors, so that the free sectors form one run
/// at the end. Files that are already in place are not touched.
///
/// This works only on a PFI image, never on a real device: it may rewrite most of the PFFS, which wears
/// the flash, and an interruption would leave the PFFS damaged. To make the files on a device consecutive,
/// defragment an image of it and write the image back (`write-pfi --pffs` writes only the sectors that differ).
///
/// The PFFS must have no errors (see [`Pffs::check`]); otherwise nothing is changed.
pub fn defragment(pfi: &mut crate::PfiImage) -> Result<Defragmented> {
    let mut pffs = Pffs::open(pfi)?;
    if let Some(p) = pffs.check().into_iter().find(Problem::is_error) {
        return Err(Error::BadPffs(p.message));
    }
    let max_fat = pffs.max_fat;
    let msb = pffs.msb.clone();
    // (directory slot, chain) of every file with data, in the order of the first sector
    let mut files: Vec<(usize, Vec<u16>)> = msb
        .dir
        .iter()
        .enumerate()
        .filter(|(_, d)| d.is_used() && d.size > 0)
        .map(|(i, d)| Ok((i, msb.chain_of(d, sector_count(d.size as usize), max_fat)?)))
        .collect::<Result<_>>()?;
    files.sort_by_key(|(_, chain)| chain[0]);

    let mut report = Defragmented {
        files_fragmented: files.iter().filter(|(_, c)| fragments(c) > 1).count(),
        ..Defragmented::default()
    };
    // Read everything first: a file may move onto sectors of another file.
    let data: Vec<Vec<u8>> = files
        .iter()
        .map(|(i, _)| pffs.read_entry(&msb, &msb.dir[*i], usize::MAX))
        .collect::<Result<_>>()?;

    let mut work = msb.clone();
    for f in work.fat[1..max_fat].iter_mut() {
        if *f != FAT_SYSTEM && *f != FAT_INVALID {
            *f = FAT_FREE;
        }
    }
    let mut next = 1u16;
    for ((slot, old), data) in files.iter().zip(&data) {
        let mut chain = Vec::with_capacity(old.len());
        while chain.len() < old.len() {
            if next as usize >= max_fat {
                // cannot happen: the files fitted before
                return Err(Error::NoSpace {
                    needed: old.len(),
                    free: chain.len(),
                });
            }
            if work.fat[next as usize] == FAT_FREE {
                chain.push(next);
            }
            next += 1;
        }
        for (i, &s) in chain.iter().enumerate() {
            work.fat[s as usize] = chain.get(i + 1).copied().unwrap_or(FAT_END);
        }
        work.dir[*slot].chain = chain[0];
        if chain != *old {
            report.files_moved += 1;
            for (chunk, &s) in data.chunks(SECTOR_SIZE).zip(&chain) {
                pffs.write_sector(s, chunk, false)?;
            }
        }
    }
    pffs.batch(|b| {
        b.work = work;
        Ok(())
    })?;
    report.free_sectors = pffs.free_sectors();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FLASH_TOP, FlashSize, PfiImage};

    pub(super) fn blank_pffs() -> Pffs<PfiImage> {
        let mut all = vec![0u8; 64];
        all[8..28].copy_from_slice(b"Piece Kernel Program");
        let pfi = PfiImage::from_all_bin(&all, FlashSize::K512).unwrap();
        Pffs::format(pfi).unwrap()
    }

    #[test]
    fn check_fit_counts_sectors_and_entries() {
        let mut p = blank_pffs();
        let free = p.free_sectors();
        assert_eq!(p.free_entries(), MAX_DIR);
        p.write_file("a.dat", &[1; 5000]).unwrap(); // 2 sectors
        assert_eq!(p.free_entries(), MAX_DIR - 1);

        // 1 byte still takes a whole sector.
        let s = p.check_fit([("b.dat", 1)]).unwrap();
        assert_eq!((s.needed_sectors, s.needed_entries), (1, 1));
        // Replacing a file gives its sectors back and needs no new entry.
        let s = p.check_fit([("a.dat", 4096 * (free - 1))]).unwrap();
        assert_eq!((s.free_sectors, s.needed_entries), (free, 0));
        // The last of duplicate names counts.
        assert!(p.check_fit([("c.dat", 4096 * free), ("c.dat", 1)]).is_ok());
        // Small files that fit by bytes but not by sectors.
        let many: Vec<String> = (0..free - 1).map(|i| format!("f{i}")).collect();
        assert!(matches!(
            p.check_fit(many.iter().map(|n| (n.as_str(), 10))),
            Err(Error::WontFit(_))
        ));
        // Too many files for the directory.
        let mut p = blank_pffs();
        p.batch(|b| {
            for i in 0..MAX_DIR {
                b.write_file(&format!("e{i}"), &[])?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(p.free_entries(), 0);
        let e = p.check_fit([("x", 0)]).unwrap_err();
        assert!(matches!(
            e,
            Error::WontFit(Space {
                needed_entries: 1,
                free_entries: 0,
                ..
            })
        ));
    }

    #[test]
    fn names() {
        assert!(validate_name("startup.pex").is_ok());
        assert!(validate_name("a").is_ok());
        assert!(validate_name("abcdefgh.ijk").is_ok());
        assert_eq!(validate_name(""), Err(NameError::EmptyBase));
        assert_eq!(validate_name("abcdefghi"), Err(NameError::BaseTooLong));
        assert_eq!(validate_name("a.bcde"), Err(NameError::ExtTooLong));
        assert_eq!(validate_name("a."), Err(NameError::EmptyExt));
        assert_eq!(validate_name("A.pex"), Err(NameError::BadChar));
        assert_eq!(validate_name("a.b.c"), Err(NameError::BadChar));
        assert_eq!(validate_name("a-b"), Err(NameError::BadChar));
    }

    #[test]
    fn suggest() {
        assert_eq!(suggest_name("Startup.PEX").as_deref(), Some("startup.pex"));
        assert_eq!(suggest_name("my-long-name.data").as_deref(), Some("my_long_.dat"));
        assert_eq!(suggest_name(".bashrc").as_deref(), Some("_bashrc"));
        assert_eq!(suggest_name("日本語"), Some("___".to_string()));
    }

    #[test]
    fn format_layout() {
        let p = blank_pffs();
        let msb = p.master_block();
        assert_eq!(msb.mark_ptr, 0x00c2_8004);
        assert_eq!(msb.fat[0], FAT_SYSTEM);
        // 512 KiB: the PFFS spans 0xc28000-0xc80000 = 88 sectors
        assert_eq!(p.max_fat(), 88);
        assert_eq!(msb.fat[88], FAT_INVALID);
        assert_eq!(p.free_sectors(), 87);
        assert_eq!(p.capacity_sectors(), 87);
        assert!(p.files().is_empty());
    }

    #[test]
    fn write_read_delete() {
        let mut p = blank_pffs();
        let data: Vec<u8> = (0..10000u32).map(|i| i as u8).collect();
        p.write_file("test.bin", &data).unwrap();
        assert_eq!(p.read_file("test.bin").unwrap(), data);
        assert_eq!(p.free_sectors(), 87 - 3);
        assert!(p.check().is_empty());

        // the same contents after reopening
        let mut p = Pffs::open(p.into_inner()).unwrap();
        assert_eq!(p.read_file("test.bin").unwrap(), data);
        assert_eq!(p.read_file_head("test.bin", 5).unwrap(), &data[..5]);

        p.delete_file("test.bin").unwrap();
        assert!(p.files().is_empty());
        assert_eq!(p.free_sectors(), 87);
        assert!(matches!(p.read_file("test.bin"), Err(Error::FileNotFound(_))));
    }

    #[test]
    fn overwrite_uses_new_sectors_first() {
        let mut p = blank_pffs();
        p.write_file("a.bin", &[1; 5000]).unwrap();
        let first_chain = p.find("a.bin").unwrap().chain;
        p.write_file("a.bin", &[2; 100]).unwrap();
        let f = p.find("a.bin").unwrap();
        assert_ne!(f.chain, first_chain);
        assert_eq!(f.index, 0);
        assert_eq!(p.read_file("a.bin").unwrap(), vec![2; 100]);
        assert_eq!(p.files().len(), 1);
        assert_eq!(p.free_sectors(), 86);
        assert!(p.check().is_empty());
    }

    #[test]
    fn overwrite_reuses_old_sectors_when_full() {
        let mut p = blank_pffs();
        let big = vec![7u8; 80 * SECTOR_SIZE];
        p.write_file("big.bin", &big).unwrap();
        assert_eq!(p.free_sectors(), 7);
        let big2 = vec![8u8; 84 * SECTOR_SIZE];
        p.write_file("big.bin", &big2).unwrap();
        assert_eq!(p.read_file("big.bin").unwrap(), big2);
        assert_eq!(p.free_sectors(), 3);
        assert!(p.check().is_empty());
        assert!(matches!(
            p.write_file("more.bin", &vec![0; 4 * SECTOR_SIZE]),
            Err(Error::NoSpace { needed: 4, free: 3 })
        ));
    }

    #[test]
    fn empty_file() {
        let mut p = blank_pffs();
        p.write_file("empty", &[]).unwrap();
        let f = p.find("empty").unwrap();
        assert_eq!((f.size, f.chain), (0, FAT_END));
        assert_eq!(p.read_file("empty").unwrap(), Vec::<u8>::new());
        assert!(p.check().is_empty());
        p.delete_file("empty").unwrap();
        assert_eq!(p.free_sectors(), 87);
    }

    #[test]
    fn rename() {
        let mut p = blank_pffs();
        p.write_file("a.txt", b"hello").unwrap();
        p.write_file("b.txt", b"world").unwrap();
        assert!(matches!(
            p.rename_file("a.txt", "b.txt"),
            Err(Error::FileExists(_))
        ));
        assert!(matches!(
            p.rename_file("a.txt", "B.txt"),
            Err(Error::BadName { .. })
        ));
        p.rename_file("a.txt", "c.txt").unwrap();
        assert_eq!(p.read_file("c.txt").unwrap(), b"hello");
        assert!(p.find("a.txt").is_none());
    }

    #[test]
    fn directory_full() {
        let mut p = blank_pffs();
        for i in 0..MAX_DIR {
            p.write_file(&format!("f{i}"), &[]).unwrap();
        }
        assert!(matches!(
            p.write_file("one_more", &[]),
            Err(Error::DirectoryFull(_))
        ));
    }

    #[test]
    fn does_not_write_outside_pffs() {
        let p = blank_pffs();
        assert!(p.sector_addr(0).is_err());
        assert!(p.sector_addr(88).is_err());
        assert_eq!(p.sector_addr(1).unwrap(), FLASH_TOP + 0x29000);
    }

    #[test]
    fn unformatted_is_rejected() {
        let mut all = vec![0u8; 64];
        all[8..28].copy_from_slice(b"Piece Kernel Program");
        let pfi = PfiImage::from_all_bin(&all, FlashSize::K512).unwrap();
        assert!(matches!(Pffs::open(pfi), Err(Error::NotFormatted)));
    }
}

/// Tests about the number of flash rewrites.
#[cfg(test)]
mod wear_tests {
    use super::*;
    use crate::{FLASH_TOP, FlashSize, PfiImage, SystemInfo};
    use tests::blank_pffs;

    /// A Flash that records erase/program calls and can be made to fail after a given number of programs.
    struct Counting {
        inner: PfiImage,
        erases: Vec<u32>,
        programs: Vec<u32>,
        fail_after_programs: Option<usize>,
    }

    impl Counting {
        fn new() -> Self {
            let mut all = vec![0u8; 64];
            all[8..28].copy_from_slice(b"Piece Kernel Program");
            let pfi = PfiImage::from_all_bin(&all, FlashSize::K512).unwrap();
            let pfi = Pffs::format(pfi).unwrap().into_inner();
            Counting {
                inner: pfi,
                erases: Vec::new(),
                programs: Vec::new(),
                fail_after_programs: None,
            }
        }
        fn reset(&mut self) {
            self.erases.clear();
            self.programs.clear();
        }
        fn msb_erases(&self) -> usize {
            let top = self.inner.sysinfo().pffs_top;
            self.erases.iter().filter(|&&a| a == top).count()
        }
    }

    impl Flash for Counting {
        fn sysinfo(&self) -> &SystemInfo {
            self.inner.sysinfo()
        }
        fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
            self.inner.read(addr, buf)
        }
        fn erase_sector(&mut self, addr: u32) -> Result<()> {
            self.erases.push(addr);
            self.inner.erase_sector(addr)
        }
        fn program(&mut self, addr: u32, data: &[u8]) -> Result<()> {
            if self.fail_after_programs.is_some_and(|n| self.programs.len() >= n) {
                return Err(Error::Device("USB disconnected (test)".into()));
            }
            self.programs.push(addr);
            self.inner.program(addr, data)
        }
    }

    fn sectors(n: usize, fill: u8) -> Vec<u8> {
        vec![fill; n * SECTOR_SIZE]
    }

    #[test]
    fn batch_writes_master_block_once() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        p.flash_mut().reset();
        p.batch(|b| {
            b.write_file("a.bin", &[1; 100])?;
            b.write_file("b.bin", &[2; 100])?;
            b.write_file("c.bin", &[3; 100])?;
            b.delete_file("b.bin")
        })
        .unwrap();
        assert_eq!(p.flash().msb_erases(), 1);
        // a fresh image: the data sectors are already erased, so no erase is needed
        assert_eq!(p.flash().erases.len(), 1);
        assert_eq!(p.files().len(), 2);
    }

    #[test]
    fn identical_rewrite_touches_nothing() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        assert!(p.write_file("a.bin", &sectors(3, 7)).unwrap());
        p.flash_mut().reset();
        assert!(!p.write_file("a.bin", &sectors(3, 7)).unwrap());
        assert!(p.flash().erases.is_empty());
        assert!(p.flash().programs.is_empty());
        // formatting an already empty PFFS writes nothing either
        let mut c = Counting::new();
        c.reset();
        let p = Pffs::format(c).unwrap();
        assert!(p.flash().erases.is_empty() && p.flash().programs.is_empty());
    }

    #[test]
    fn rewrite_file_erases_every_sector_even_when_the_same() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        p.write_file("a.bin", &sectors(3, 7)).unwrap();
        let chain = p.find("a.bin").unwrap().chain;
        p.flash_mut().reset();
        p.batch(|b| b.rewrite_file("a.bin", &sectors(3, 7))).unwrap();
        // every sector of the file, in place; the master block is the same and not written
        assert_eq!(p.flash().erases.len(), 3);
        assert_eq!(p.flash().msb_erases(), 0);
        assert_eq!(p.find("a.bin").unwrap().chain, chain);
        assert_eq!(p.read_file("a.bin").unwrap(), sectors(3, 7));
        // a new file is written the same way
        p.flash_mut().reset();
        p.batch(|b| b.rewrite_file("b.bin", &sectors(2, 1))).unwrap();
        assert_eq!(p.flash().erases.len() - p.flash().msb_erases(), 2);
        assert_eq!(p.read_file("b.bin").unwrap(), sectors(2, 1));
    }

    #[test]
    fn in_place_overwrite_rewrites_only_changed_sectors() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        let mut data = sectors(4, 7);
        p.write_file("a.bin", &data).unwrap();
        let chain = p.find("a.bin").unwrap().chain;
        p.flash_mut().reset();

        data[SECTOR_SIZE * 2 + 10] = 0;
        assert!(p.write_file("a.bin", &data).unwrap());
        // only the one changed sector; size and chain are unchanged, so the master block is not written
        assert_eq!(p.flash().erases.len(), 1);
        assert_eq!(p.flash().msb_erases(), 0);
        assert_eq!(p.find("a.bin").unwrap().chain, chain);
        assert_eq!(p.read_file("a.bin").unwrap(), data);

        // same number of sectors but smaller size: the data is not rewritten, only the master block
        p.flash_mut().reset();
        p.write_file("a.bin", &data[..data.len() - 1]).unwrap();
        assert_eq!(p.flash().msb_erases(), 1);
        assert_eq!(p.flash().erases.len(), 1);
        assert!(p.flash().programs.len() == 1);
        assert_eq!(p.read_file("a.bin").unwrap(), &data[..data.len() - 1]);
        assert!(p.check().is_empty());
    }

    #[test]
    fn copy_on_write_keeps_old_file_when_interrupted() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        p.set_overwrite_policy(OverwritePolicy::CopyOnWrite);
        p.write_file("a.bin", &sectors(3, 1)).unwrap();
        p.flash_mut().reset();
        p.flash_mut().fail_after_programs = Some(2);
        assert!(p.write_file("a.bin", &sectors(3, 2)).is_err());

        let mut flash = p.into_inner();
        flash.fail_after_programs = None;
        let mut p = Pffs::open(flash).unwrap();
        assert_eq!(p.read_file("a.bin").unwrap(), sectors(3, 1));
        assert!(p.check().is_empty());
    }

    #[test]
    fn batch_failure_keeps_earlier_operations() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        let r = p.batch(|b| {
            b.write_file("ok.bin", &[1; 10])?;
            b.write_file("huge.bin", &sectors(100, 0))
        });
        assert!(matches!(r, Err(Error::NoSpace { .. })));
        let mut p = Pffs::open(p.into_inner()).unwrap();
        assert_eq!(p.read_file("ok.bin").unwrap(), vec![1; 10]);
        assert!(p.find("huge.bin").is_none());
    }

    #[test]
    fn batch_does_not_reuse_freshly_freed_sectors_while_space_remains() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        p.write_file("old.bin", &sectors(2, 1)).unwrap();
        let old: Vec<u16> = {
            let d = p.msb.dir[p.msb.find_index("old.bin").unwrap()];
            p.chain_of(&d, 2).unwrap()
        };
        p.batch(|b| {
            b.delete_file("old.bin")?;
            b.write_file("new.bin", &sectors(2, 2))
        })
        .unwrap();
        let d = p.msb.dir[p.msb.find_index("new.bin").unwrap()];
        let new = p.chain_of(&d, 2).unwrap();
        assert!(new.iter().all(|s| !old.contains(s)));
        let _ = FLASH_TOP;
    }

    fn chain(p: &Pffs<impl Flash>, name: &str) -> Vec<u16> {
        let d = p.msb.dir[p.msb.find_index(name).unwrap()];
        p.chain_of(&d, sector_count(d.size as usize)).unwrap()
    }

    /// a.bin, b.bin, c.bin, d.bin of 2, 1, 3, 1 sectors at 1-2, 3, 4-6, 7; then b.bin and d.bin are deleted.
    fn with_holes() -> Pffs<PfiImage> {
        let mut p = blank_pffs();
        for (n, len) in [("a.bin", 2), ("b.bin", 1), ("c.bin", 3), ("d.bin", 1)] {
            p.write_file(n, &sectors(len, len as u8)).unwrap();
        }
        p.batch(|b| {
            b.delete_file("b.bin")?;
            b.delete_file("d.bin")
        })
        .unwrap();
        p
    }

    #[test]
    fn writes_go_to_the_shortest_free_run_that_fits() {
        let mut p = with_holes();
        // free: 3 (1 sector) and 7.. (the rest)
        p.write_file("one.bin", &sectors(1, 9)).unwrap();
        assert_eq!(chain(&p, "one.bin"), [3]);
        p.write_file("two.bin", &sectors(2, 9)).unwrap();
        assert_eq!(chain(&p, "two.bin"), [7, 8]);
        assert!(p.check().is_empty());
    }

    #[test]
    fn writes_are_spread_only_when_no_run_fits() {
        // fill every sector with a file of its own, then free every other sector of the first 10
        let mut p = blank_pffs();
        p.batch(|b| {
            for i in 0..87 {
                b.write_file(&format!("f{i}"), &sectors(1, 1))?;
            }
            Ok(())
        })
        .unwrap();
        p.batch(|b| {
            for i in (0..10).step_by(2) {
                b.delete_file(&format!("f{i}"))?;
            }
            Ok(())
        })
        .unwrap();
        p.write_file("spread.bin", &sectors(3, 3)).unwrap();
        assert_eq!(chain(&p, "spread.bin"), [1, 3, 5]);
        let notices: Vec<_> = p
            .check()
            .into_iter()
            .filter(|q| q.severity == Severity::Notice)
            .collect();
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0]
                .message
                .starts_with("spread.bin: not in consecutive sectors (3 parts)")
        );
    }

    #[test]
    fn defragment_packs_files_and_keeps_contents() {
        let mut p = with_holes();
        p.write_file("frag.bin", &sectors(3, 5)).unwrap(); // the shortest run that fits: 7-9
        p.batch(|b| b.delete_file("frag.bin")).unwrap();
        // make a fragmented file by hand: 3, 7, 8
        p.batch(|b| {
            b.work.fat[3] = 7;
            b.work.fat[7] = 8;
            b.work.fat[8] = FAT_END;
            b.work.dir[1] = DirEntry {
                name: entry_name("frag.bin"),
                attr: 0,
                resv: 0,
                chain: 3,
                size: (3 * SECTOR_SIZE) as u32,
            };
            Ok(())
        })
        .unwrap();
        let before: Vec<(String, Vec<u8>)> = p
            .files()
            .iter()
            .map(|f| (f.name.clone(), p.read_file(&f.name).unwrap()))
            .collect();
        assert!(p.check().iter().any(|q| q.severity == Severity::Notice));

        let mut pfi = p.into_inner();
        let r = defragment(&mut pfi).unwrap();
        assert_eq!(r.files_fragmented, 1);
        // a.bin stays at 1-2; frag.bin (first at 3) goes to 3-5, c.bin to 6-8
        assert_eq!(r.files_moved, 2);
        assert_eq!(r.free_sectors, 87 - 8);

        let mut p = Pffs::open(pfi).unwrap();
        assert!(p.check().is_empty());
        assert_eq!(chain(&p, "a.bin"), [1, 2]);
        assert_eq!(chain(&p, "frag.bin"), [3, 4, 5]);
        assert_eq!(chain(&p, "c.bin"), [6, 7, 8]);
        for (name, data) in before {
            assert_eq!(p.read_file(&name).unwrap(), data, "{name}");
        }
        // nothing to do the second time
        let mut pfi = p.into_inner();
        let image = pfi.to_bytes();
        let r = defragment(&mut pfi).unwrap();
        assert_eq!((r.files_moved, r.files_fragmented), (0, 0));
        assert_eq!(pfi.to_bytes(), image);
    }

    #[test]
    fn defragment_refuses_a_broken_pffs() {
        let mut p = blank_pffs();
        p.write_file("a.bin", &sectors(2, 1)).unwrap();
        p.batch(|b| {
            b.work.fat[1] = 1; // a loop
            Ok(())
        })
        .unwrap();
        let mut pfi = p.into_inner();
        assert!(matches!(defragment(&mut pfi), Err(Error::BadPffs(_))));
    }
}
