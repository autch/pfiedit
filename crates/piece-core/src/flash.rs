use crate::{Error, Result, SystemInfo};

/// フラッシュ ROM の先頭アドレス（S1C33209 のアドレス空間上）。
pub const FLASH_TOP: u32 = 0x00c0_0000;

/// 消去・書き込みの単位（SST39VF400A / 39VF160 のセクタ）。PFFS のセクタも同じ大きさ。
pub const SECTOR_SIZE: usize = 4096;

/// `len` バイトを格納するのに必要なセクタ数。
pub fn sector_count(len: usize) -> usize {
    len.div_ceil(SECTOR_SIZE)
}

/// PFFS が必要とするフラッシュへのアクセス手段。
///
/// PFI ファイルはメモリ上のバッファへ、実機は USB 越しのコマンドへ、それぞれ写像する。
/// 実機のフラッシュ（SST39VF400A / 39VF160）の書き換え耐性はセクタあたり 10 万回程度なので、
/// 書き換えは [`update_sector`] を通して、不要な消去を避ける。
pub trait Flash {
    /// このフラッシュの SYSTEMINFO（PFFS の範囲などを含む）。
    fn sysinfo(&self) -> &SystemInfo;

    /// `addr` から `buf.len()` バイトを読み出す。
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<()>;

    /// `addr`（セクタ境界）のセクタを消去する（全バイトが 0xff になる）。
    fn erase_sector(&mut self, addr: u32) -> Result<()>;

    /// 消去済みの領域へ `data` を書き込む。1 セクタの中に収まること。
    /// NOR フラッシュなので、書き込みはビットを 1 から 0 にすることしかできない。
    fn program(&mut self, addr: u32, data: &[u8]) -> Result<()>;

    /// 一連の書き換えを始める前に呼ばれる。実機ではここでアプリを停止する。
    fn begin_update(&mut self) -> Result<()> {
        Ok(())
    }

    /// 一連の書き換えを終えた後に呼ばれる（失敗時も呼ばれる）。実機ではアプリを再開する。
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

/// [`update_sector`] が実際に行ったこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorUpdate {
    /// 既に同じ内容だったので何もしなかった。
    Unchanged,
    /// 消去済みだったので、消去せずに書き込んだ。
    Programmed,
    /// 消去してから書き込んだ。
    ErasedAndProgrammed,
}

/// 書き換えの回数の集計。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WearStats {
    /// 消去したセクタ数。
    pub erased: usize,
    /// 消去せずに書き込んだセクタ数。
    pub programmed_only: usize,
    /// 内容が同じで書き換えを省いたセクタ数。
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

/// `addr`（セクタ境界）のセクタを、先頭が `data`、残りが 0xff になるように書き換える。
///
/// 先に現在の内容を読み、同じなら何もしない。全バイトが 0xff（消去済み）なら消去を省く。
/// マスターブロックのように、セクタ全体の内容に意味がある場合に使う。
pub fn update_sector<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<SectorUpdate> {
    update(flash, addr, data, true)
}

/// `addr`（セクタ境界）のセクタの先頭を `data` にする。`data` より後ろの内容は問わない。
///
/// ファイルの最後のセクタのように、サイズより後ろが読まれない場合に使う。
/// 先頭が既に同じなら何もせず、先頭部分が消去済みなら消去を省く。
pub fn update_sector_data<F: Flash + ?Sized>(flash: &mut F, addr: u32, data: &[u8]) -> Result<SectorUpdate> {
    update(flash, addr, data, false)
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
    // 末尾の 0xff は消去状態のままでよいので書かない。
    let end = data.iter().rposition(|&b| b != 0xff).map_or(0, |i| i + 1);
    if end > 0 {
        flash.program(addr, &data[..end])?;
    }
    Ok(if blank {
        SectorUpdate::Programmed
    } else {
        SectorUpdate::ErasedAndProgrammed
    })
}
