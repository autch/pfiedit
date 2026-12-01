//! 実機の P/ECE と USB で通信する（pieceif.dll と同じプロトコル）。
//!
//! nusb を使うので、C ライブラリや DLL は不要。各 OS での前提:
//! - Windows: Zadig などで P/ECE (VID 0e19 / PID 1000) に WinUSB ドライバを入れておく
//! - Linux: udev ルールで `/dev/bus/usb/...` への書き込み権限を与える
//! - macOS: 追加の設定は不要
//!
//! プロトコルは 1 バイトのコマンド番号に引数（リトルエンディアン）が続く形で、
//! エンドポイント 0x02 へ送り、応答があるものは 0x82 から受け取る。

use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use piece_core::srf::parse_srf;
use piece_core::{FLASH_TOP, Flash, SECTOR_SIZE, SystemInfo};

pub const VENDOR_ID: u16 = 0x0e19;
pub const PRODUCT_ID: u16 = 0x1000;

const EP_OUT: u8 = 0x02;
const EP_IN: u8 = 0x82;

/// 1 回のコマンドで転送する最大量（isd の TBUFSIZ と同じ 32KiB）。
const MAX_CHUNK: usize = 32 * 1024;

/// フラッシュ書き込み時にデータを置く SRAM 上の作業領域（isd と同じ）。
const FLASH_STAGING: u32 = 0x0013_0000;

/// コマンド番号。
mod cmd {
    pub const VERSION: u8 = 0;
    pub const EXEC: u8 = 1;
    pub const READ_MEM: u8 = 2;
    pub const WRITE_MEM: u8 = 3;
    pub const SET_APP_STAT: u8 = 4;
    pub const GET_APP_STAT: u8 = 5;
    pub const FLASH_ERASE: u8 = 8;
    pub const FLASH_WRITE: u8 = 9;
    pub const RTC_SET: u8 = 15;
    pub const APP_PAUSE: u8 = 16;
    pub const LCD_INFO: u8 = 17;
    pub const HEAP_ADDR: u8 = 18;
}

/// 各機能が必要とする BIOS バージョン（pieceif.c / isdsub.c より）。
mod need {
    pub const FLASH: u16 = 31;
    pub const PFFS: u16 = 44;
    pub const APP_PAUSE: u16 = 0x102;
    pub const HEAP: u16 = 0x103;
    pub const RTC: u16 = 0x101;
    pub const NO_WAIT: u16 = 0x107;
}

/// LCD の画面バッファの大きさ（128×88、1 バイト 1 ドット）。
pub const LCD_WIDTH: usize = 128;
pub const LCD_HEIGHT: usize = 88;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("P/ECE が見つかりません（USB に接続されているか確認してください）")]
    NotFound,

    #[error("P/ECE を開けません: {0}{hint}", hint = permission_hint())]
    Open(#[source] nusb::Error),

    #[error("USB エラー: {0}")]
    Usb(#[from] nusb::Error),

    #[error("USB 転送エラー: {0}")]
    Transfer(#[from] TransferError),

    #[error("応答が短すぎます（{expected} バイト中 {got} バイト）")]
    ShortResponse { expected: usize, got: usize },

    #[error("この機能には BIOS {} 以上が必要です（接続中: {}）", SystemInfo::version_string(*.need), SystemInfo::version_string(*.have))]
    UnsupportedVersion { need: u16, have: u16 },

    #[error("アプリの{0}を確認できませんでした（タイムアウト）")]
    AppControlTimeout(&'static str),

    #[error("フラッシュの{op}に失敗しました（0x{addr:06x}、コード {code}）")]
    FlashFailed { op: &'static str, addr: u32, code: i16 },

    #[error("PFFS 領域の外 (0x{0:06x}) へは USB 経由で書き込めません")]
    OutsidePffs(u32),

    #[error("画面バッファの取得がタイムアウトしました")]
    LcdTimeout,

    #[error(transparent)]
    Core(#[from] piece_core::Error),
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        "\n（権限がない場合は udev ルールで VID 0e19 / PID 1000 への書き込みを許可してください）"
    } else if cfg!(windows) {
        "\n（Zadig で P/ECE に WinUSB ドライバを入れてあるか確認してください）"
    } else {
        ""
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<Error> for piece_core::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Core(c) => c,
            e => piece_core::Error::Device(Box::new(e)),
        }
    }
}

/// 接続されている P/ECE を列挙する。
pub fn list_devices() -> Result<Vec<nusb::DeviceInfo>> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .collect())
}

/// 接続した P/ECE。
pub struct Piece {
    device: nusb::Device,
    ep_out: nusb::Endpoint<Bulk, Out>,
    ep_in: nusb::Endpoint<Bulk, In>,
    sysinfo: SystemInfo,
    /// アプリ停止中か（begin_update/end_update の入れ子に備える）
    stop_depth: u32,
}

impl Piece {
    /// 最初に見つかった P/ECE を開く。
    pub fn open_first() -> Result<Self> {
        let info = list_devices()?.into_iter().next().ok_or(Error::NotFound)?;
        Self::open(&info)
    }

    pub fn open(info: &nusb::DeviceInfo) -> Result<Self> {
        let device = info.open().wait().map_err(Error::Open)?;
        if device.active_configuration().is_err() {
            let _ = device.set_configuration(1).wait();
        }
        let iface = device.claim_interface(0).wait().map_err(Error::Open)?;
        let ep_out = iface.endpoint::<Bulk, Out>(EP_OUT)?;
        let ep_in = iface.endpoint::<Bulk, In>(EP_IN)?;
        let mut piece = Piece {
            device,
            ep_out,
            ep_in,
            sysinfo: SystemInfo::from_bytes(&[0; 32]).unwrap(),
            stop_depth: 0,
        };
        piece.refresh_version()?;
        Ok(piece)
    }

    pub fn sysinfo(&self) -> &SystemInfo {
        &self.sysinfo
    }

    pub fn bios_version(&self) -> u16 {
        self.sysinfo.bios_ver
    }

    /// 緊急カーネル（先頭 2 セクタ）で動いているか。この状態では PFFS は扱えない。
    pub fn is_emergency_kernel(&self) -> bool {
        self.sysinfo.is_emergency_kernel()
    }

    fn require(&self, need: u16) -> Result<()> {
        let have = self.bios_version();
        if have < need {
            return Err(Error::UnsupportedVersion { need, have });
        }
        Ok(())
    }

    fn timeout_for(len: usize) -> Duration {
        // 既定は pieceif と同じ 500ms。大きな転送はその分だけ延ばす。
        Duration::from_millis(500 + (len / 1024) as u64 * 10)
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        let c = self
            .ep_out
            .transfer_blocking(data.to_vec().into(), Self::timeout_for(data.len()));
        c.status?;
        Ok(())
    }

    /// 最大 `len` バイトを受け取る。IN 転送は最大パケット長の倍数で要求する必要があるので切り上げ、
    /// 短いパケットで終わったところまでを返す。
    fn recv(&mut self, len: usize) -> Result<Vec<u8>> {
        let mps = self.ep_in.max_packet_size().max(1);
        let req = len.div_ceil(mps).max(1) * mps;
        let c = self
            .ep_in
            .transfer_blocking(Buffer::new(req), Self::timeout_for(req));
        c.status?;
        let mut v = c.buffer.into_vec();
        v.truncate(c.actual_len.min(len));
        Ok(v)
    }

    fn cmd_w(&mut self, cmd: &[u8], data: &[u8]) -> Result<()> {
        self.send(cmd)?;
        if !data.is_empty() {
            self.send(data)?;
        } else if self.bios_version() < need::NO_WAIT {
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    }

    fn cmd_r(&mut self, cmd: &[u8], len: usize) -> Result<Vec<u8>> {
        self.send(cmd)?;
        self.recv(len)
    }

    fn cmd_r_exact(&mut self, cmd: &[u8], len: usize) -> Result<Vec<u8>> {
        let v = self.cmd_r(cmd, len)?;
        if v.len() < len {
            return Err(Error::ShortResponse {
                expected: len,
                got: v.len(),
            });
        }
        Ok(v)
    }

    /// バージョン情報（SYSTEMINFO）を取得し直す。
    pub fn refresh_version(&mut self) -> Result<&SystemInfo> {
        let mut first = Vec::new();
        for attempt in 0..3 {
            first = self.cmd_r(&[cmd::VERSION], 8)?;
            if first.len() == 8 {
                break;
            }
            if attempt == 2 {
                return Err(Error::ShortResponse {
                    expected: 8,
                    got: first.len(),
                });
            }
            let _ = self.device.reset().wait();
        }
        let ver = u16::from_le_bytes([first[4], first[5]]);
        let mut raw = [0u8; 32];
        raw[..8].copy_from_slice(&first);
        if ver >= 21 {
            let n = if ver >= 25 { 32 } else { 24 };
            let full = self.cmd_r_exact(&[cmd::VERSION, n as u8], n)?;
            raw[..n].copy_from_slice(&full);
        }
        self.sysinfo = SystemInfo::from_bytes(&raw)?;
        Ok(&self.sysinfo)
    }

    /// 実機のメモリ（SRAM・フラッシュなど）を読む。
    pub fn read_mem(&mut self, addr: u32, buf: &mut [u8]) -> Result<()> {
        let mut a = addr;
        for chunk in buf.chunks_mut(MAX_CHUNK) {
            let mut c = [0u8; 9];
            c[0] = cmd::READ_MEM;
            c[1..5].copy_from_slice(&a.to_le_bytes());
            c[5..9].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
            let v = self.cmd_r_exact(&c, chunk.len())?;
            chunk.copy_from_slice(&v[..chunk.len()]);
            a += chunk.len() as u32;
        }
        Ok(())
    }

    /// 実機のメモリ（SRAM）へ書く。フラッシュへは書けない。
    pub fn write_mem(&mut self, addr: u32, data: &[u8]) -> Result<()> {
        let mut a = addr;
        for chunk in data.chunks(MAX_CHUNK) {
            let mut c = [0u8; 9];
            c[0] = cmd::WRITE_MEM;
            c[1..5].copy_from_slice(&a.to_le_bytes());
            c[5..9].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
            self.cmd_w(&c, chunk)?;
            a += chunk.len() as u32;
        }
        Ok(())
    }

    /// `addr` から実行する。
    pub fn exec(&mut self, addr: u32) -> Result<()> {
        let mut c = [0u8; 5];
        c[0] = cmd::EXEC;
        c[1..5].copy_from_slice(&addr.to_le_bytes());
        self.cmd_w(&c, &[])
    }

    fn set_app_stat(&mut self, stat: u8) -> Result<()> {
        self.cmd_w(&[cmd::SET_APP_STAT, stat], &[])
    }

    fn get_app_stat(&mut self) -> Result<i16> {
        let v = self.cmd_r_exact(&[cmd::GET_APP_STAT], 2)?;
        Ok(i16::from_le_bytes([v[0], v[1]]))
    }

    fn app_ctrl(&mut self, stat: u8, target: i16, what: &'static str) -> Result<()> {
        self.set_app_stat(stat)?;
        if self.bios_version() < 22 {
            std::thread::sleep(Duration::from_millis(20));
            return Ok(());
        }
        for _ in 0..100 {
            if self.get_app_stat()? == target {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(Error::AppControlTimeout(what))
    }

    /// 実行中のアプリを停止する。
    pub fn app_stop(&mut self) -> Result<()> {
        self.app_ctrl(3, 0, "停止")
    }

    /// アプリを（再）開始する。
    pub fn app_start(&mut self) -> Result<()> {
        self.app_ctrl(1, 2, "開始")
    }

    pub fn app_pause(&mut self, pause: bool) -> Result<()> {
        self.require(need::APP_PAUSE)?;
        self.cmd_w(&[cmd::APP_PAUSE, pause as u8], &[])
    }

    /// フラッシュの 1 セクタを消去する（カーネルが内蔵 RAM に転送したルーチンで実行される）。
    fn flash_erase(&mut self, addr: u32) -> Result<()> {
        self.require(need::FLASH)?;
        let mut c = [0u8; 5];
        c[0] = cmd::FLASH_ERASE;
        c[1..5].copy_from_slice(&addr.to_le_bytes());
        let v = self.cmd_r_exact(&c, 2)?;
        let code = i16::from_le_bytes([v[0], v[1]]);
        if code != 0 {
            return Err(Error::FlashFailed {
                op: "消去",
                addr,
                code,
            });
        }
        Ok(())
    }

    /// SRAM の `src` から `len` バイトをフラッシュの `dst` へ書く。
    fn flash_write(&mut self, dst: u32, src: u32, len: u32) -> Result<()> {
        self.require(need::FLASH)?;
        let mut c = [0u8; 13];
        c[0] = cmd::FLASH_WRITE;
        c[1..5].copy_from_slice(&dst.to_le_bytes());
        c[5..9].copy_from_slice(&src.to_le_bytes());
        c[9..13].copy_from_slice(&len.to_le_bytes());
        let v = self.cmd_r_exact(&c, 2)?;
        let code = i16::from_le_bytes([v[0], v[1]]);
        if code != 0 {
            return Err(Error::FlashFailed {
                op: "書き込み",
                addr: dst,
                code,
            });
        }
        Ok(())
    }

    /// 実機の時計を合わせる。
    pub fn set_rtc(&mut self, year: u16, mon: u8, day: u8, hour: u8, min: u8, sec: u8) -> Result<()> {
        self.require(need::RTC)?;
        let mut c = [0u8; 10];
        c[0] = cmd::RTC_SET;
        c[2..4].copy_from_slice(&year.to_le_bytes());
        c[4..10].copy_from_slice(&[mon, day, hour, min, sec, 0]);
        self.cmd_w(&c, &[])
    }

    /// ヒープ管理領域の先頭アドレス。
    pub fn heap_addr(&mut self) -> Result<u32> {
        self.require(need::HEAP)?;
        let v = self.cmd_r_exact(&[cmd::HEAP_ADDR], 4)?;
        Ok(u32::from_le_bytes(v[..4].try_into().unwrap()))
    }

    /// 画面をキャプチャする。戻り値は 128×88 の各ドットの階調（0〜3）。
    pub fn capture_lcd(&mut self) -> Result<Vec<u8>> {
        self.app_pause(true)?;
        let r = (|| {
            for _ in 0..100 {
                let v = self.cmd_r_exact(&[cmd::LCD_INFO], 12)?;
                if v[0] != 0 {
                    let vbuff = u32::from_le_bytes(v[8..12].try_into().unwrap());
                    let mut buf = vec![0u8; LCD_WIDTH * LCD_HEIGHT];
                    self.read_mem(vbuff, &mut buf)?;
                    return Ok(buf);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(Error::LcdTimeout)
        })();
        let e = self.app_pause(false);
        let v = r?;
        e?;
        Ok(v)
    }

    /// .srf を転送する。`run` なら転送後にアプリとして開始する（isd の `ismWriteSrfFile`）。
    pub fn load_srf(&mut self, srf: &[u8], run: bool) -> Result<()> {
        let sections = parse_srf(srf)?;
        if !self.is_emergency_kernel() {
            self.app_stop()?;
        }
        for s in &sections {
            self.write_mem(s.addr, &s.data)?;
        }
        if run {
            self.app_start()?;
        }
        Ok(())
    }

    fn check_pffs_range(&self, addr: u32, len: usize) -> Result<()> {
        let si = &self.sysinfo;
        let end = addr as u64 + len as u64;
        if addr < si.pffs_top || end > si.pffs_end as u64 {
            return Err(Error::OutsidePffs(addr));
        }
        Ok(())
    }

    /// フラッシュ全体を読み出す（PFI の吸い出し用）。`progress` には読み終えたバイト数と全体が渡る。
    pub fn read_flash(&mut self, mut progress: impl FnMut(usize, usize)) -> Result<Vec<u8>> {
        let size = self.sysinfo.flash_size();
        let mut data = vec![0xff; size];
        for (i, chunk) in data.chunks_mut(MAX_CHUNK).enumerate() {
            self.read_mem(FLASH_TOP + (i * MAX_CHUNK) as u32, chunk)?;
            progress(((i + 1) * MAX_CHUNK).min(size), size);
        }
        Ok(data)
    }
}

impl Flash for Piece {
    fn sysinfo(&self) -> &SystemInfo {
        &self.sysinfo
    }

    fn read(&mut self, addr: u32, buf: &mut [u8]) -> piece_core::Result<()> {
        Ok(self.read_mem(addr, buf)?)
    }

    /// PFFS 領域のセクタだけを消去できる。カーネル領域はカーネル自身が実行中のため、
    /// このコマンドでは書き換えない（カーネル更新は ku を使う別の手順で行う）。
    fn erase_sector(&mut self, addr: u32) -> piece_core::Result<()> {
        self.check_pffs_range(addr, SECTOR_SIZE)?;
        if (addr - FLASH_TOP) as usize % SECTOR_SIZE != 0 {
            return Err(piece_core::Error::Unaligned(addr));
        }
        self.require(need::PFFS)?;
        Ok(self.flash_erase(addr)?)
    }

    /// データを SRAM の作業領域へ送ってから、カーネルにフラッシュへ書き込ませる。
    fn program(&mut self, addr: u32, data: &[u8]) -> piece_core::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.check_pffs_range(addr, data.len())?;
        let offset = (addr - FLASH_TOP) as usize % SECTOR_SIZE;
        if offset + data.len() > SECTOR_SIZE {
            return Err(piece_core::Error::SectorOverflow(offset + data.len()));
        }
        self.require(need::PFFS)?;
        self.write_mem(FLASH_STAGING, data)?;
        Ok(self.flash_write(addr, FLASH_STAGING, data.len() as u32)?)
    }

    fn begin_update(&mut self) -> piece_core::Result<()> {
        if self.stop_depth == 0 {
            self.require(need::PFFS)?;
            self.app_stop()?;
        }
        self.stop_depth += 1;
        Ok(())
    }

    fn end_update(&mut self) -> piece_core::Result<()> {
        self.stop_depth = self.stop_depth.saturating_sub(1);
        if self.stop_depth == 0 {
            self.app_start()?;
        }
        Ok(())
    }
}
