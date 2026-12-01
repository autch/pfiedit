use std::io::Write;
use std::path::Path;

use crate::{Error, FLASH_TOP, Flash, Result, SECTOR_SIZE, SystemInfo};

/// PFI ヘッダのシグネチャ（ファイル上のバイト列は `'1' 'I' 'F' 'P'`）。
/// 下位 8 ビットはバージョンとして扱い、照合しない。
pub const PFI_SIGNATURE: u32 = 0x5046_4931;

/// ヘッダ（シグネチャ 4 + オフセット 4 + SYSTEMINFO 32）の大きさ。
const PFI_HEADER_LEN: usize = 8 + SystemInfo::LEN;

/// 新しく書き出す PFI で、フラッシュ本体を置くオフセット（16 バイト境界）。
/// 古い PFI は 40 を使っているので、読むときは必ずヘッダの値に従う。
pub const PFI_IMAGE_OFFSET: u32 = 48;

/// all.bin の先頭付近（オフセット 8）にある署名。
const KERNEL_SIGNATURE: &[u8] = b"Piece Kernel Program";

/// all.bin を置く位置。先頭 2 セクタ（緊急カーネルの領域）の直後。
const KERNEL_OFFSET: usize = 2 * SECTOR_SIZE;

/// 実機のリセットベクタ（0xc02004、リトルエンディアン）。mkpfi が先頭セクタに置く。
const BOOT_VECTOR: [u8; 4] = [0x04, 0x20, 0xc0, 0x00];

/// 新規作成する PFI のフラッシュ容量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashSize {
    /// 512 KiB（SST39VF400A、初期の P/ECE）
    K512,
    /// 2 MiB（SST39VF160）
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

/// メモリ上に展開した PFI イメージ。
#[derive(Debug, Clone)]
pub struct PfiImage {
    sysinfo: SystemInfo,
    /// 読み込んだファイルのシグネチャ（下位 8 ビットのバージョンを保存するため）。
    signature: u32,
    /// 読み込んだファイルでのフラッシュ本体のオフセット（情報表示用）。
    source_offset: u32,
    /// フラッシュの中身（`FLASH_TOP` から `flash_size()` バイト）。
    data: Vec<u8>,
    modified: bool,
}

impl PfiImage {
    /// PFI ファイルのバイト列から読み込む。ファイルが短い場合、足りない部分は 0xff とする。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < PFI_HEADER_LEN {
            return Err(Error::Truncated {
                what: "PFI ヘッダ",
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
                "イメージのオフセットが小さすぎます ({offset})"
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

    /// PFI ファイルのバイト列にする（フラッシュ本体のオフセットは常に 48）。
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PFI_IMAGE_OFFSET as usize + self.data.len());
        out.extend_from_slice(&self.signature.to_le_bytes());
        out.extend_from_slice(&PFI_IMAGE_OFFSET.to_le_bytes());
        out.extend_from_slice(&self.sysinfo.to_bytes());
        out.resize(PFI_IMAGE_OFFSET as usize, 0xff);
        out.extend_from_slice(&self.data);
        out
    }

    /// 同じディレクトリに一時ファイルを書いてから置き換える。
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

    /// all.bin（カーネルイメージ）から新しい PFI を作る（mkpfi 相当）。
    ///
    /// 実機の先頭 2 セクタにある緊急カーネルは all.bin に含まれないので、
    /// 先頭セクタにはリセットベクタだけを置く（エミュレータはここから起動する）。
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

    /// 実機などから読み出したフラッシュの中身と SYSTEMINFO から作る。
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

    /// 読み込んだファイルでのフラッシュ本体のオフセット（旧形式は 40）。
    pub fn source_offset(&self) -> u32 {
        self.source_offset
    }

    /// 前回の読み込み・保存の後に変更されたか。
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// SYSTEMINFO を書き換える。PFFS の範囲を変えるとフラッシュの大きさも変わる。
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

    /// 実機の NOR フラッシュと同じく、書き込みはビットを落とすだけ（現在値との AND）。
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

        // オフセット 40 の旧形式
        let mut old = bytes[..PFI_HEADER_LEN].to_vec();
        old[4..8].copy_from_slice(&40u32.to_le_bytes());
        old.extend_from_slice(pfi.data());
        let back = PfiImage::from_bytes(&old).unwrap();
        assert_eq!(back.source_offset(), 40);
        assert_eq!(back.data(), pfi.data());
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
