//! Programs that can be loaded into the memory of a device: SRF33 objects (.srf) from the EPSON
//! toolchain and ELF executables from the LLVM toolchain.

use crate::{Error, Result};

/// A chunk of data to place in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub addr: u32,
    pub data: Vec<u8>,
}

impl Segment {
    /// One past the last address of this segment.
    pub fn end(&self) -> u64 {
        self.addr as u64 + self.data.len() as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramFormat {
    Srf,
    Elf,
}

impl std::fmt::Display for ProgramFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ProgramFormat::Srf => "SRF",
            ProgramFormat::Elf => "ELF",
        })
    }
}

/// A parsed program: the segments to write into memory, sorted by address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub format: ProgramFormat,
    pub segments: Vec<Segment>,
}

const ELF_MAGIC: &[u8] = b"\x7fELF";

/// `e_machine` of the S1C33 (EM_SE_C33).
pub const EM_SE_C33: u16 = 107;

impl Program {
    /// Parse an .srf or an ELF, telling them apart by their contents.
    pub fn parse(b: &[u8]) -> Result<Self> {
        let (format, mut segments) = if b.starts_with(ELF_MAGIC) {
            (ProgramFormat::Elf, parse_elf(b)?)
        } else {
            (ProgramFormat::Srf, crate::srf::parse_srf(b)?)
        };
        segments.sort_by_key(|s| s.addr);
        if segments.is_empty() {
            return Err(Error::BadProgram("no data to load".into()));
        }
        Ok(Program { format, segments })
    }

    /// Lowest address and one past the highest address covered by the segments.
    pub fn range(&self) -> (u32, u64) {
        let start = self.segments.iter().map(|s| s.addr).min().unwrap_or(0);
        let end = self.segments.iter().map(|s| s.end()).max().unwrap_or(0);
        (start, end)
    }

    /// Total number of bytes to transfer.
    pub fn len(&self) -> usize {
        self.segments.iter().map(|s| s.data.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Extract the loadable segments of an S1C33 ELF executable.
///
/// Like ppack, this uses the program headers: every `PT_LOAD` segment with file contents is placed at its
/// load address (`p_paddr`). Sections whose run-time address differs from their load address (such as
/// `.fastrun` / `.fastdata`, which crt0 copies into internal RAM) therefore land where crt0 expects them.
/// Segments without file contents (pure BSS) are skipped; crt0 clears the BSS at startup.
pub fn parse_elf(b: &[u8]) -> Result<Vec<Segment>> {
    let bad = |m: String| Error::BadProgram(m);
    if b.len() < 52 || !b.starts_with(ELF_MAGIC) {
        return Err(bad("not an ELF file".into()));
    }
    if b[4] != 1 || b[5] != 1 {
        return Err(bad("not a 32-bit little-endian ELF".into()));
    }
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()));
    let machine = u16_at(18).unwrap();
    if machine != EM_SE_C33 {
        return Err(bad(format!(
            "e_machine is {machine}, expected {EM_SE_C33} (S1C33)"
        )));
    }
    let phoff = u32_at(28).unwrap() as usize;
    let phentsize = u16_at(42).unwrap() as usize;
    let phnum = u16_at(44).unwrap() as usize;
    if phoff == 0 || phnum == 0 {
        return Err(bad("the ELF has no program headers".into()));
    }
    if phentsize < 32 {
        return Err(bad(format!(
            "program header entries are too small ({phentsize} bytes)"
        )));
    }

    const PT_LOAD: u32 = 1;
    let mut out = Vec::new();
    for i in 0..phnum {
        let h = phoff + i * phentsize;
        let field =
            |o: usize| u32_at(h + o).ok_or_else(|| bad(format!("program header {i} is outside the file")));
        if field(0)? != PT_LOAD {
            continue;
        }
        let offset = field(4)? as usize;
        let paddr = field(12)?;
        let filesz = field(16)? as usize;
        if filesz == 0 {
            continue;
        }
        let data = b.get(offset..offset + filesz).ok_or_else(|| {
            bad(format!(
                "segment {i} (0x{offset:x}, {filesz} bytes) is outside the file"
            ))
        })?;
        out.push(Segment {
            addr: paddr,
            data: data.to_vec(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal ELF with the given (type, paddr, data, memsz) program headers.
    fn build_elf(machine: u16, segs: &[(u32, u32, &[u8], u32)]) -> Vec<u8> {
        let phoff = 52usize;
        let data_top = phoff + 32 * segs.len();
        let mut b = vec![0u8; data_top];
        b[..4].copy_from_slice(ELF_MAGIC);
        b[4] = 1;
        b[5] = 1;
        b[18..20].copy_from_slice(&machine.to_le_bytes());
        b[28..32].copy_from_slice(&(phoff as u32).to_le_bytes());
        b[42..44].copy_from_slice(&32u16.to_le_bytes());
        b[44..46].copy_from_slice(&(segs.len() as u16).to_le_bytes());
        for (i, (ty, paddr, data, memsz)) in segs.iter().enumerate() {
            let h = phoff + 32 * i;
            let off = b.len() as u32;
            b[h..h + 4].copy_from_slice(&ty.to_le_bytes());
            b[h + 4..h + 8].copy_from_slice(&off.to_le_bytes());
            b[h + 8..h + 12].copy_from_slice(&(paddr ^ 0xff00_0000).to_le_bytes()); // vaddr differs
            b[h + 12..h + 16].copy_from_slice(&paddr.to_le_bytes());
            b[h + 16..h + 20].copy_from_slice(&(data.len() as u32).to_le_bytes());
            b[h + 20..h + 24].copy_from_slice(&memsz.to_le_bytes());
            b.extend_from_slice(data);
        }
        b
    }

    #[test]
    fn elf_uses_paddr_and_skips_bss_and_non_load() {
        let elf = build_elf(
            EM_SE_C33,
            &[
                (1, 0x100100, b"data", 4),
                (1, 0x100000, b"code", 4),
                (1, 0x100200, b"", 0x400), // BSS
                (4, 0x100300, b"note", 4), // PT_NOTE
            ],
        );
        let p = Program::parse(&elf).unwrap();
        assert_eq!(p.format, ProgramFormat::Elf);
        assert_eq!(
            p.segments,
            vec![
                Segment {
                    addr: 0x100000,
                    data: b"code".to_vec()
                },
                Segment {
                    addr: 0x100100,
                    data: b"data".to_vec()
                },
            ]
        );
        assert_eq!(p.range(), (0x100000, 0x100104));
        assert_eq!(p.len(), 8);
    }

    #[test]
    fn elf_for_other_machine_is_rejected() {
        let elf = build_elf(40, &[(1, 0x100000, b"code", 4)]);
        assert!(matches!(Program::parse(&elf), Err(Error::BadProgram(_))));
    }

    #[test]
    fn truncated_elf_is_rejected() {
        let mut elf = build_elf(EM_SE_C33, &[(1, 0x100000, b"code", 4)]);
        elf.truncate(elf.len() - 2);
        assert!(Program::parse(&elf).is_err());
    }
}
