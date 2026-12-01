//! .pex（P/ECE 実行ファイル）のヘッダ・タイトル・アイコンの読み取り。
//!
//! ヘッダは P/ECE SDK `piece.h` の `pffsFileHEADER`（24 バイト、リトルエンディアン）。
//! タイトルは `ofs_name` からの NUL 終端 Shift_JIS 文字列、アイコンは `ofs_icon` からの
//! 32×32 ドット・1 ドット 2 ビット（1 バイトに 4 ドット、上位ビットが左）の 256 バイト。

use crate::{Error, Result};

pub const HEADER_LEN: usize = 24;
pub const ICON_SIZE: usize = 32;
const ICON_BYTES: usize = ICON_SIZE * ICON_SIZE / 4;
const MAX_TITLE: usize = 256;

/// ppack が付けるマーク。カーネル更新プログラム (ku) もこれを確認する。
pub const PEX_MARK: u8 = b'X';
/// 圧縮なしの実行形式。
pub const TYPE_EXE: u8 = 0x01;
/// zlib 圧縮ありの実行形式。
pub const TYPE_EXE_COMPRESSED: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PexHeader {
    pub mark: u8,
    pub file_type: u8,
    pub ofs_data: u16,
    pub ofs_name: u16,
    pub ofs_icon: u16,
    pub resv2: u32,
    pub top_adrs: u32,
    pub length: u32,
    pub crc32: u32,
}

impl PexHeader {
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < HEADER_LEN {
            return Err(Error::Truncated {
                what: "pex ヘッダ",
                len: b.len(),
            });
        }
        let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        Ok(PexHeader {
            mark: b[0],
            file_type: b[1],
            ofs_data: u16_at(2),
            ofs_name: u16_at(4),
            ofs_icon: u16_at(6),
            resv2: u32_at(8),
            top_adrs: u32_at(12),
            length: u32_at(16),
            crc32: u32_at(20),
        })
    }
}

/// 32×32 のアイコン。各ドットは 0（白）〜 3（黒）の 4 階調。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icon {
    pixels: Vec<u8>,
}

impl Icon {
    pub fn from_packed(b: &[u8]) -> Option<Self> {
        let b = b.get(..ICON_BYTES)?;
        let pixels = b
            .iter()
            .flat_map(|&byte| [byte >> 6, (byte >> 4) & 3, (byte >> 2) & 3, byte & 3])
            .collect();
        Some(Icon { pixels })
    }

    /// (x, y) のドットの階調（0〜3）。
    pub fn pixel(&self, x: usize, y: usize) -> u8 {
        self.pixels[y * ICON_SIZE + x]
    }

    /// 行優先の階調値 1024 個。
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// 8 ビットのグレースケール（255 が白）に変換する。
    pub fn to_gray8(&self) -> Vec<u8> {
        self.pixels.iter().map(|&p| 255 - p * 85).collect()
    }
}

/// .pex から読み取った表示用の情報。
#[derive(Debug, Clone)]
pub struct PexInfo {
    pub header: PexHeader,
    pub title: Option<String>,
    pub icon: Option<Icon>,
}

impl PexInfo {
    /// ファイルの先頭部分（通常は先頭 1 セクタで足りる）から読み取る。
    pub fn parse(b: &[u8]) -> Result<Self> {
        let header = PexHeader::from_bytes(b)?;
        let title = (header.ofs_name != 0)
            .then(|| b.get(header.ofs_name as usize..))
            .flatten()
            .map(|s| {
                let s = &s[..s.len().min(MAX_TITLE)];
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                let (text, _, _) = encoding_rs::SHIFT_JIS.decode(&s[..end]);
                text.trim_end().to_string()
            })
            .filter(|t| !t.is_empty());
        let icon = (header.ofs_icon != 0)
            .then(|| b.get(header.ofs_icon as usize..))
            .flatten()
            .and_then(Icon::from_packed);
        Ok(PexInfo { header, title, icon })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_title_and_icon() {
        let mut b = vec![0u8; HEADER_LEN];
        b[0] = PEX_MARK;
        b[1] = TYPE_EXE_COMPRESSED;
        b[4..6].copy_from_slice(&(HEADER_LEN as u16).to_le_bytes());
        // "テスト" in Shift_JIS
        let title = [0x83, 0x65, 0x83, 0x58, 0x83, 0x67, 0x00];
        b.extend_from_slice(&title);
        let ofs_icon = b.len() as u16;
        b[6..8].copy_from_slice(&ofs_icon.to_le_bytes());
        let mut icon = vec![0u8; ICON_BYTES];
        icon[0] = 0b00_01_10_11;
        b.extend_from_slice(&icon);

        let info = PexInfo::parse(&b).unwrap();
        assert_eq!(info.header.mark, PEX_MARK);
        assert_eq!(info.title.as_deref(), Some("テスト"));
        let icon = info.icon.unwrap();
        assert_eq!(
            [
                icon.pixel(0, 0),
                icon.pixel(1, 0),
                icon.pixel(2, 0),
                icon.pixel(3, 0)
            ],
            [0, 1, 2, 3]
        );
        assert_eq!(icon.to_gray8()[..4], [255, 170, 85, 0]);
    }

    #[test]
    fn no_title_no_icon() {
        let b = vec![0u8; HEADER_LEN];
        let info = PexInfo::parse(&b).unwrap();
        assert!(info.title.is_none() && info.icon.is_none());
    }
}
