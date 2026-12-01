//! PFFS（P/ECE Flash File System）。
//!
//! PFFS の先頭セクタ（`pffs_top`）がマスターブロックで、署名・ディレクトリ 96 個・FAT 496 個を持つ。
//! 1 セクタは 4096 バイト。FAT のインデックスは PFFS 先頭からのセクタ番号で、0 はマスターブロック自身。
//! 階層ディレクトリはなく、ファイル名は `[0-9a-z_]{1,8}(\.[0-9a-z_]{1,3})?`。
//!
//! 書き換えの方針は P/ECE カーネル (`sysdev/pcekn/file.c`) と isd (`isdsub.c`) に従う。
//! ただしファイルの上書きでは、空きが足りる限り旧データと別のセクタへ書き、
//! 最後にマスターブロックを書き換える（途中で失敗しても元のファイルが残る）。

use std::collections::HashSet;

use crate::flash::{WearStats, update_sector, update_sector_data};
use crate::{Error, Flash, Result, SECTOR_SIZE, sector_count};

pub const MAX_DIR: usize = 96;
pub const MAX_FAT: usize = 496;

/// 空きセクタ。
pub const FAT_FREE: u16 = 0xffff;
/// チェーンの終端。
pub const FAT_END: u16 = 0xeeee;
/// PFFS の範囲外（512KB 版などで FAT の後半が使えない部分）。
pub const FAT_INVALID: u16 = 0xdddd;
/// システム用（マスターブロック）。
pub const FAT_SYSTEM: u16 = 0xcccc;

/// マスターブロックの署名。
pub const PFFS_SIGNATURE: &[u8] = b"PFFS Master Block";

const MARK_LEN: usize = 32;
const DIR_LEN: usize = 32;
const NAME_LEN: usize = 24;
const _: () = assert!(MARK_LEN + DIR_LEN * MAX_DIR + 2 * MAX_FAT == SECTOR_SIZE);

/// ディレクトリエントリ（32 バイト）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirEntry {
    pub name: [u8; NAME_LEN],
    pub attr: u8,
    pub resv: u8,
    /// 先頭セクタの番号（空ファイルは `FAT_END`）。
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

    /// 使用中か（名前の先頭が 0 でも 0xff でもない）。
    pub fn is_used(&self) -> bool {
        !matches!(self.name[0], 0 | 0xff)
    }

    /// NUL までの名前。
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

/// マスターブロック（4096 バイト）。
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
                what: "マスターブロック",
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

    /// 初期化直後のマスターブロック（isd の `ismPFFSInit` と同じ内容）。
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

/// ファイル一覧の 1 項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// ディレクトリ上の位置（0〜95）。
    pub index: usize,
    pub name: String,
    pub attr: u8,
    pub size: u32,
    pub chain: u16,
}

/// 検査で見つかった問題の重さ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// 読み書きには影響しない不整合。
    Warning,
    /// ファイルが正しく読めない、または書き込みで他のファイルを壊しうる不整合。
    Error,
}

/// [`Pffs::check`] が見つけた問題。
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
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self.severity {
            Severity::Warning => "警告",
            Severity::Error => "エラー",
        };
        write!(f, "{tag}: {}", self.message)
    }
}

/// ファイル名が PFFS の規則に合わない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("名前が空です")]
    EmptyBase,
    #[error("名前部分は 8 文字までです")]
    BaseTooLong,
    #[error("拡張子が空です")]
    EmptyExt,
    #[error("拡張子は 3 文字までです")]
    ExtTooLong,
    #[error("使える文字は小文字の英字・数字・'_' だけです")]
    BadChar,
}

/// ファイル名を検査する（カーネルの `check_fname` と同じ規則）。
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

/// PC 側のファイル名から PFFS で使える名前の候補を作る（英大文字は小文字に、使えない文字は '_' に）。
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

    /// ファイルのサイズに必要な数だけチェーンをたどる。範囲外・循環はエラー。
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
                return Err(broken(format!("セクタ番号 0x{s:04x} が範囲外です")));
            }
            if !seen.insert(s) {
                return Err(broken(format!("セクタ {s} でチェーンが循環しています")));
            }
            out.push(s);
            s = self.fat[s as usize];
        }
        Ok(out)
    }

    /// 解放のために、終端までチェーンをたどる（壊れていても途中まで返す）。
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

/// 既存ファイルを同じセクタ数で上書きするときの方針。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverwritePolicy {
    /// 内容が変わったセクタだけをその場で書き換える。書き換え回数が最も少なく、
    /// サイズも同じならマスターブロックも書き換えない。
    /// 途中で失敗すると、そのファイルの中身が新旧混在しうる（他のファイルは壊れない）。
    #[default]
    InPlace,
    /// 常に空きセクタへ書いてから、マスターブロックで切り替える。
    /// 途中で失敗しても元のファイルが残るが、ファイルの全セクタを書き換える。
    CopyOnWrite,
}

/// フラッシュ上の PFFS。
///
/// 書き換えはすべて [`Pffs::batch`] の中で行い、マスターブロックはバッチの最後に一度だけ書く。
/// マスターブロックは位置が固定で、操作のたびに同じセクタを消去するため、
/// 複数ファイルの操作は 1 つのバッチにまとめること。
pub struct Pffs<F: Flash> {
    flash: F,
    msb: MasterBlock,
    top: u32,
    max_fat: usize,
    policy: OverwritePolicy,
    stats: WearStats,
}

impl<F: Flash> Pffs<F> {
    /// マスターブロックを読み込んで開く。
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

    /// PFFS を初期化する（全ファイルが消える）。既に空の状態なら書き換えない。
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

    /// マスターブロックを読み直す（実機側で内容が変わった場合など）。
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

    /// これまでに行った書き換えの集計。
    pub fn wear_stats(&self) -> WearStats {
        self.stats
    }

    /// FAT のうち PFFS の範囲内にある数（マスターブロックを含む）。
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

    /// ファイルに使えるセクタの総数（システム用・範囲外を除く）。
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

    /// ファイルの先頭から最大 `max_len` バイトを読む（.pex のヘッダだけ欲しい場合など）。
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

    fn write_sector(&mut self, sector: u16, data: &[u8]) -> Result<()> {
        let addr = self.sector_addr(sector)?;
        // サイズより後ろは読まれないので、最後のセクタの余りは問わない。
        let u = update_sector_data(&mut self.flash, addr, data)?;
        self.stats.record(u);
        Ok(())
    }

    /// 一連の書き換えをまとめて行う。マスターブロックは最後に一度だけ（変化があった場合のみ）書く。
    ///
    /// 途中の操作が失敗した場合も、それまでに成功した操作は反映してからエラーを返す。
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

    /// ファイルを書き込む。同名のファイルがあれば置き換える。
    pub fn write_file(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.batch(|b| b.write_file(name, data))
    }

    pub fn delete_file(&mut self, name: &str) -> Result<()> {
        self.batch(|b| b.delete_file(name))
    }

    pub fn rename_file(&mut self, old: &str, new: &str) -> Result<()> {
        self.batch(|b| b.rename_file(old, new))
    }

    /// 整合性を検査し、見つかった問題を列挙する（空なら問題なし）。
    pub fn check(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut owner: Vec<Option<usize>> = vec![None; self.max_fat];
        for (i, d) in self.msb.dir.iter().enumerate().filter(|(_, d)| d.is_used()) {
            let name = d.name_str();
            if let Err(e) = validate_name(&name) {
                problems.push(Problem::warning(format!("{name}: ファイル名が不正です（{e}）")));
            }
            let needed = sector_count(d.size as usize);
            match self.chain_of(d, needed) {
                Err(e) => problems.push(Problem::error(e.to_string())),
                Ok(chain) => {
                    for &s in &chain {
                        match owner[s as usize] {
                            Some(j) => problems.push(Problem::error(format!(
                                "{name}: セクタ {s} が {} と重複しています",
                                self.msb.dir[j].name_str()
                            ))),
                            None => owner[s as usize] = Some(i),
                        }
                    }
                    let last = chain.last().map(|&s| self.msb.fat[s as usize]).unwrap_or(d.chain);
                    // カーネルはサイズを見て読むので、終端の値が違っても読み出しには影響しない。
                    if last != FAT_END {
                        problems.push(Problem::warning(format!(
                            "{name}: チェーンが終端 (0x{FAT_END:04x}) で終わっていません（0x{last:04x}）"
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
                    "セクタ {s} は使用中ですが、どのファイルにも属していません"
                )));
            }
        }
        problems
    }
}

/// [`Pffs::batch`] の中で使う操作。ディレクトリと FAT の変更は作業用のコピーに溜め、
/// バッチの最後にマスターブロックへまとめて書く。
pub struct Batch<'a, F: Flash> {
    pffs: &'a mut Pffs<F>,
    work: MasterBlock,
}

impl<F: Flash> Batch<'_, F> {
    /// このバッチでの変更を反映したファイル一覧。
    pub fn files(&self) -> Vec<FileEntry> {
        self.work.files()
    }

    pub fn free_sectors(&self) -> usize {
        self.work.free_sectors(self.pffs.max_fat)
    }

    /// ファイルを書き込む。同名のファイルがあれば置き換える。内容が同じなら何もしない。
    pub fn write_file(&mut self, name: &str, data: &[u8]) -> Result<()> {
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
            // 中身が同じなら書き換えない。
            if d.size == size
                && self
                    .pffs
                    .read_entry(&self.work.clone(), &d, usize::MAX)
                    .ok()
                    .as_deref()
                    == Some(data)
            {
                return Ok(());
            }
            // 同じセクタ数なら、変わったセクタだけをその場で書き換える。
            let old_needed = sector_count(d.size as usize);
            if self.pffs.policy == OverwritePolicy::InPlace
                && old_needed == needed
                && let Ok(chain) = self.work.chain_of(&d, needed, max_fat)
            {
                for (chunk, &s) in data.chunks(SECTOR_SIZE).zip(&chain) {
                    self.pffs.write_sector(s, chunk)?;
                }
                // 既存のチェーンが長すぎる場合の余りは解放し、終端を正す。
                for s in self.work.chain_lenient(&d, max_fat) {
                    if !chain.contains(&s) {
                        self.work.fat[s as usize] = FAT_FREE;
                    }
                }
                if let Some(&last) = chain.last() {
                    self.work.fat[last as usize] = FAT_END;
                }
                self.work.dir[idx].size = size;
                return Ok(());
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

        // まだマスターブロックに書かれていない変更で空いたセクタ（このバッチで削除・置換したもの）は、
        // バッチが途中で失敗したときに元のファイルを壊さないよう、最後の手段として使う。
        let committed = &self.pffs.msb.fat;
        let free_now = |s: u16| self.work.fat[s as usize] == FAT_FREE;
        let mut sectors: Vec<u16> = (1..max_fat as u16)
            .filter(|&s| free_now(s) && committed[s as usize] == FAT_FREE)
            .take(needed)
            .collect();
        if sectors.len() < needed {
            let rest: Vec<u16> = (1..max_fat as u16)
                .filter(|&s| free_now(s) && committed[s as usize] != FAT_FREE)
                .chain(old_sectors.iter().copied())
                .take(needed - sectors.len())
                .collect();
            sectors.extend(rest);
        }
        if sectors.len() < needed {
            return Err(Error::NoSpace {
                needed,
                free: self.free_sectors() + old_sectors.len(),
            });
        }

        for (chunk, &s) in data.chunks(SECTOR_SIZE).zip(&sectors) {
            self.pffs.write_sector(s, chunk)?;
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
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FLASH_TOP, FlashSize, PfiImage};

    fn blank_pffs() -> Pffs<PfiImage> {
        let mut all = vec![0u8; 64];
        all[8..28].copy_from_slice(b"Piece Kernel Program");
        let pfi = PfiImage::from_all_bin(&all, FlashSize::K512).unwrap();
        Pffs::format(pfi).unwrap()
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
        // 512KB: PFFS は 0xc28000-0xc80000 = 88 セクタ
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

        // 再オープンしても同じ内容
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

/// フラッシュの書き換え回数に関するテスト。
#[cfg(test)]
mod wear_tests {
    use super::*;
    use crate::{FLASH_TOP, FlashSize, PfiImage, SystemInfo};

    /// 消去・書き込みの呼び出しを記録し、指定回数の書き込み後に失敗させられる Flash。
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
                return Err(Error::Device("USB が切れた（テスト）".into()));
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
        // 新品のイメージなのでデータセクタは消去済みで、消去は不要
        assert_eq!(p.flash().erases.len(), 1);
        assert_eq!(p.files().len(), 2);
    }

    #[test]
    fn identical_rewrite_touches_nothing() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        p.write_file("a.bin", &sectors(3, 7)).unwrap();
        p.flash_mut().reset();
        p.write_file("a.bin", &sectors(3, 7)).unwrap();
        assert!(p.flash().erases.is_empty());
        assert!(p.flash().programs.is_empty());
        // 既に空の PFFS の初期化も書き換えない
        let mut c = Counting::new();
        c.reset();
        let p = Pffs::format(c).unwrap();
        assert!(p.flash().erases.is_empty() && p.flash().programs.is_empty());
    }

    #[test]
    fn in_place_overwrite_rewrites_only_changed_sectors() {
        let mut p = Pffs::open(Counting::new()).unwrap();
        let mut data = sectors(4, 7);
        p.write_file("a.bin", &data).unwrap();
        let chain = p.find("a.bin").unwrap().chain;
        p.flash_mut().reset();

        data[SECTOR_SIZE * 2 + 10] = 0;
        p.write_file("a.bin", &data).unwrap();
        // 変わった 1 セクタだけ。サイズもチェーンも同じなのでマスターブロックは書かない
        assert_eq!(p.flash().erases.len(), 1);
        assert_eq!(p.flash().msb_erases(), 0);
        assert_eq!(p.find("a.bin").unwrap().chain, chain);
        assert_eq!(p.read_file("a.bin").unwrap(), data);

        // 同じセクタ数でサイズだけ縮む場合は、データは書き換えずマスターブロックだけ書き換わる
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
}
