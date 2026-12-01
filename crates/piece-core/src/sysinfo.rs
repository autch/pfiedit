use crate::{Error, FLASH_TOP, Result};

/// P/ECE のハードウェア情報ブロック（P/ECE SDK `piece.h` の SYSTEMINFO、32 バイト）。
///
/// 実機からはバージョン取得コマンドで、PFI ファイルからはヘッダで得られる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemInfo {
    /// この構造体のサイズ（32）。
    pub size: u16,
    /// ハードウェアバージョン（上位バイトが major、下位が minor）。
    pub hard_ver: u16,
    /// BIOS（カーネル）バージョン。緊急カーネルは 24。
    pub bios_ver: u16,
    /// BIOS の日付。YY(7):MM(4):DD(5)、YY は 2000 年からの年数。
    pub bios_date: u16,
    /// システムクロック (Hz)。
    pub sys_clock: u32,
    /// VDDE（周辺）電圧 (mV)。
    pub vdde_voltage: u16,
    pub resv1: u16,
    /// SRAM の開始アドレス。
    pub sram_top: u32,
    /// SRAM の終了アドレス + 1。
    pub sram_end: u32,
    /// PFFS の開始アドレス（マスターブロックの位置）。
    pub pffs_top: u32,
    /// PFFS の終了アドレス（+1）。フラッシュ容量もここから決まる。
    pub pffs_end: u32,
}

impl SystemInfo {
    pub const LEN: usize = 32;

    /// 緊急カーネルが報告する BIOS バージョン。
    pub const EMERGENCY_BIOS_VER: u16 = 24;

    /// mkpfi の既定値（標準的な P/ECE）。`pffs_end` は容量に合わせて設定すること。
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

    /// リトルエンディアンの 32 バイトから読む。短い場合（旧カーネルは 24 バイト）は残りを 0 とみなす。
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

    /// PFFS の範囲がフラッシュ上でセクタ境界に揃っているかなどを検査する。
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::BadSystemInfo(m.to_string()));
        if self.pffs_top < FLASH_TOP || self.pffs_end <= self.pffs_top {
            return bad("PFFS の範囲が不正です");
        }
        if (self.pffs_top - FLASH_TOP) % crate::SECTOR_SIZE as u32 != 0
            || (self.pffs_end - FLASH_TOP) % crate::SECTOR_SIZE as u32 != 0
        {
            return bad("PFFS の範囲がセクタ境界に揃っていません");
        }
        if self.flash_size() > 16 << 20 {
            return bad("フラッシュ容量が大きすぎます");
        }
        Ok(())
    }

    /// フラッシュ容量（`pffs_end - FLASH_TOP` を 2 のべき乗に切り上げたもの）。
    pub fn flash_size(&self) -> usize {
        (self.pffs_end.saturating_sub(FLASH_TOP) as usize).next_power_of_two()
    }

    pub fn is_emergency_kernel(&self) -> bool {
        self.bios_ver == Self::EMERGENCY_BIOS_VER
    }

    /// BIOS の日付を (年, 月, 日) に分解する。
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
