// Portions of this file are derived from the P/ECE SDK (include/piece.h),
// Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc., and are redistributed under the
// terms described in LICENSE-PIECE-SDK.md. AQUAPLUS is not responsible for this software.
// The remaining parts are under the MIT License.

use crate::{Error, FLASH_TOP, Result};

/// Hardware information block of the P/ECE (SYSTEMINFO in `piece.h` of the P/ECE SDK, 32 bytes).
///
/// Obtained from a real device with the version command, or from the header of a PFI file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemInfo {
    /// Size of this structure (32).
    pub size: u16,
    /// Hardware version (major in the high byte, minor in the low byte).
    pub hard_ver: u16,
    /// BIOS (kernel) version. The emergency kernel reports 24.
    pub bios_ver: u16,
    /// BIOS date: YY(7):MM(4):DD(5), where YY counts years from 2000.
    pub bios_date: u16,
    /// System clock (Hz).
    pub sys_clock: u32,
    /// VDDE (peripheral) voltage (mV).
    pub vdde_voltage: u16,
    pub resv1: u16,
    /// Start address of the SRAM.
    pub sram_top: u32,
    /// End address of the SRAM + 1.
    pub sram_end: u32,
    /// Start address of the PFFS (location of the master block).
    pub pffs_top: u32,
    /// End address of the PFFS (+1). The flash size is derived from this.
    pub pffs_end: u32,
}

impl SystemInfo {
    pub const LEN: usize = 32;

    /// BIOS version reported by the emergency kernel.
    pub const EMERGENCY_BIOS_VER: u16 = 24;

    /// Defaults used by mkpfi (a standard P/ECE). Set `pffs_end` to match the flash size.
    pub const DEFAULT: SystemInfo = SystemInfo {
        size: 0x0020,
        hard_ver: 0x0100,
        bios_ver: 0x011d,
        bios_date: 0x0aa7,
        sys_clock: 24_000_000,
        vdde_voltage: 3300,
        resv1: 0,
        sram_top: 0x0010_0000,
        sram_end: 0x0014_0000,
        pffs_top: 0x00c2_8000,
        pffs_end: 0x00c8_0000,
    };

    /// Read from 32 little-endian bytes. Shorter input (old kernels send 24 bytes) is padded with zeros.
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < 24 {
            return Err(Error::Truncated {
                what: "SYSTEMINFO",
                len: b.len(),
            });
        }
        let mut buf = [0u8; Self::LEN];
        let n = b.len().min(Self::LEN);
        buf[..n].copy_from_slice(&b[..n]);
        let u16_at = |o: usize| u16::from_le_bytes([buf[o], buf[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
        Ok(SystemInfo {
            size: u16_at(0),
            hard_ver: u16_at(2),
            bios_ver: u16_at(4),
            bios_date: u16_at(6),
            sys_clock: u32_at(8),
            vdde_voltage: u16_at(12),
            resv1: u16_at(14),
            sram_top: u32_at(16),
            sram_end: u32_at(20),
            pffs_top: u32_at(24),
            pffs_end: u32_at(28),
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[0..2].copy_from_slice(&self.size.to_le_bytes());
        b[2..4].copy_from_slice(&self.hard_ver.to_le_bytes());
        b[4..6].copy_from_slice(&self.bios_ver.to_le_bytes());
        b[6..8].copy_from_slice(&self.bios_date.to_le_bytes());
        b[8..12].copy_from_slice(&self.sys_clock.to_le_bytes());
        b[12..14].copy_from_slice(&self.vdde_voltage.to_le_bytes());
        b[14..16].copy_from_slice(&self.resv1.to_le_bytes());
        b[16..20].copy_from_slice(&self.sram_top.to_le_bytes());
        b[20..24].copy_from_slice(&self.sram_end.to_le_bytes());
        b[24..28].copy_from_slice(&self.pffs_top.to_le_bytes());
        b[28..32].copy_from_slice(&self.pffs_end.to_le_bytes());
        b
    }

    /// Check that the PFFS range is sane and sector-aligned within the flash.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::BadSystemInfo(m.to_string()));
        if self.pffs_top < FLASH_TOP || self.pffs_end <= self.pffs_top {
            return bad("invalid PFFS range");
        }
        if (self.pffs_top - FLASH_TOP) % crate::SECTOR_SIZE as u32 != 0
            || (self.pffs_end - FLASH_TOP) % crate::SECTOR_SIZE as u32 != 0
        {
            return bad("PFFS range is not sector-aligned");
        }
        if self.flash_size() > 16 << 20 {
            return bad("flash size is too large");
        }
        Ok(())
    }

    /// Flash size (`pffs_end - FLASH_TOP` rounded up to a power of two).
    pub fn flash_size(&self) -> usize {
        (self.pffs_end.saturating_sub(FLASH_TOP) as usize).next_power_of_two()
    }

    pub fn is_emergency_kernel(&self) -> bool {
        self.bios_ver == Self::EMERGENCY_BIOS_VER
    }

    /// Split the BIOS date into (year, month, day).
    pub fn bios_date_ymd(&self) -> (u16, u8, u8) {
        let d = self.bios_date;
        (2000 + (d >> 9), ((d >> 5) & 0x0f) as u8, (d & 0x1f) as u8)
    }

    pub fn version_string(v: u16) -> String {
        format!("{}.{:02}", v >> 8, v & 0xff)
    }
}

impl std::fmt::Display for SystemInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (y, m, d) = self.bios_date_ymd();
        writeln!(
            f,
            "P/ECE H/W v{}, BIOS v{} ({y}.{m:02}.{d:02}), {:.3} MHz, {:.3} V",
            Self::version_string(self.hard_ver),
            Self::version_string(self.bios_ver),
            self.sys_clock as f64 / 1e6,
            self.vdde_voltage as f64 / 1e3,
        )?;
        writeln!(
            f,
            "SRAM 0x{:06x} - 0x{:06x} ({} KiB)",
            self.sram_top,
            self.sram_end.wrapping_sub(1),
            self.sram_end.wrapping_sub(self.sram_top) >> 10
        )?;
        write!(
            f,
            "PFFS 0x{:06x} - 0x{:06x} ({} KiB)",
            self.pffs_top,
            self.pffs_end.wrapping_sub(1),
            self.pffs_end.wrapping_sub(self.pffs_top) >> 10
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let si = SystemInfo::DEFAULT;
        assert_eq!(SystemInfo::from_bytes(&si.to_bytes()).unwrap(), si);
    }

    #[test]
    fn flash_size_rounds_up() {
        let mut si = SystemInfo::DEFAULT;
        assert_eq!(si.flash_size(), 512 << 10);
        si.pffs_end = 0x00e0_0000;
        assert_eq!(si.flash_size(), 2 << 20);
    }

    #[test]
    fn short_sysinfo_is_zero_padded() {
        let b = SystemInfo::DEFAULT.to_bytes();
        let si = SystemInfo::from_bytes(&b[..24]).unwrap();
        assert_eq!(si.pffs_top, 0);
        assert_eq!(si.sram_end, SystemInfo::DEFAULT.sram_end);
    }
}
