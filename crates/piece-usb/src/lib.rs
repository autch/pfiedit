// Portions of this file are derived from the P/ECE SDK (tools/isd/pieceif.c, tools/isd/isdsub.c and include/piece.h),
// Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc., and are redistributed under the
// terms described in LICENSE-PIECE-SDK.md. AQUAPLUS is not responsible for this software.
// The remaining parts are under the MIT License.

//! USB communication with a real P/ECE (the same protocol as pieceif.dll).
//!
//! Uses nusb, so no C library or DLL is needed. Requirements per OS:
//! - Windows: install the WinUSB driver for the P/ECE (VID 0e19 / PID 1000), e.g. with Zadig
//! - Linux: grant write access to `/dev/bus/usb/...` with a udev rule
//! - macOS: no setup needed
//!
//! Each command is a 1-byte command number followed by little-endian arguments, sent to
//! endpoint 0x02; commands with a response return it on endpoint 0x82.

use std::borrow::Cow;
use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use piece_core::program::Program;
use piece_core::{
    FLASH_TOP, Flash, PfiImage, SECTOR_SIZE, SystemInfo, WearStats, rewrite_sector, update, update_sector,
};

pub const VENDOR_ID: u16 = 0x0e19;
pub const PRODUCT_ID: u16 = 0x1000;

const EP_OUT: u8 = 0x02;
const EP_IN: u8 = 0x82;

/// Maximum amount transferred by one command (32 KiB, the same as TBUFSIZ in isd).
const MAX_CHUNK: usize = 32 * 1024;

/// Work area in SRAM where data is placed before programming the flash (the same as isd).
const FLASH_STAGING: u32 = 0x0013_0000;

/// Command numbers.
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

/// BIOS versions required by each feature (from pieceif.c / isdsub.c).
mod need {
    pub const FLASH: u16 = 31;
    pub const PFFS: u16 = 44;
    pub const APP_PAUSE: u16 = 0x102;
    pub const HEAP: u16 = 0x103;
    pub const RTC: u16 = 0x101;
    pub const NO_WAIT: u16 = 0x107;
}

/// Size of the LCD frame buffer (128x88, one byte per dot).
pub const LCD_WIDTH: usize = 128;
pub const LCD_HEIGHT: usize = 88;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no P/ECE found (check that it is connected via USB)")]
    NotFound,

    #[error("{0} P/ECEs are connected; choose one by its number or location (see `pfiedit devices`)")]
    Ambiguous(usize),

    #[error("no P/ECE matches \"{0}\" (see `pfiedit devices`)")]
    NoMatch(String),

    #[error("cannot open the P/ECE{hint}", hint = permission_hint())]
    Open(#[source] nusb::Error),

    #[error(transparent)]
    Usb(#[from] nusb::Error),

    #[error("USB transfer failed")]
    Transfer(#[from] TransferError),

    #[error("response too short ({got} of {expected} bytes)")]
    ShortResponse { expected: usize, got: usize },

    #[error("this operation requires BIOS {} or later (connected: {})", SystemInfo::version_string(*.need), SystemInfo::version_string(*.have))]
    UnsupportedVersion { need: u16, have: u16 },

    #[error("timed out waiting for the application to {0}")]
    AppControlTimeout(&'static str),

    #[error("flash {op} failed at 0x{addr:06x} (code {code})")]
    FlashFailed { op: &'static str, addr: u32, code: i16 },

    #[error("refusing to write outside the PFFS area over USB (0x{0:06x})")]
    OutsidePffs(u32),

    #[error("the image does not match the device: {0}")]
    LayoutMismatch(String),

    #[error("the compressed system area is too large for ku ({len} bytes, at most {max})")]
    ImageTooLarge { len: usize, max: usize },

    #[error(
        "the system area could not be confirmed (did ku finish? check the P/ECE, then compare with `pfiedit rip`)"
    )]
    UpdateNotConfirmed,

    #[error("unsuitable updater program: {0}")]
    BadUpdater(String),

    #[error(
        "segment at 0x{addr:06x} ({len} bytes) is outside the SRAM (0x{sram_top:06x}-0x{:06x})",
        sram_end.wrapping_sub(1)
    )]
    OutsideSram {
        addr: u32,
        len: usize,
        sram_top: u32,
        sram_end: u32,
    },

    #[error("timed out waiting for the LCD frame buffer")]
    LcdTimeout,

    #[error(transparent)]
    Core(#[from] piece_core::Error),
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        " (if access is denied, install a udev rule for VID 0e19 / PID 1000)"
    } else if cfg!(windows) {
        " (make sure the WinUSB driver is installed for it, e.g. with Zadig)"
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

/// A system area update started by [`Piece::start_system_update`].
#[derive(Debug, Clone)]
pub struct SystemUpdate {
    /// Flash addresses `ku` rewrites.
    pub addr: std::ops::Range<u32>,
    /// Size of the compressed image sent to the device.
    pub image_len: usize,
    /// Whether the kernel is rewritten, so that the device resets when `ku` is done.
    pub resets: bool,
    /// Whether `ku` marks the image in SRAM when it has written the flash (the bundled ku does, the SDK's
    /// `ku.srf` does not); see [`KU_DONE_FEATURE`].
    pub marks_done: bool,
}

/// Found in a `ku` that writes [`KU_DONE_MARK`] over the first byte of the image (the `'X'` of its
/// header) once it has written the flash.
pub const KU_DONE_FEATURE: &[u8] = b"pfiedit-ku:done-mark";

/// What such a `ku` leaves at [`update::IMAGE_ADDR`] when it is done.
pub const KU_DONE_MARK: u8 = b'D';

/// Whether `ku` marks the image when it is done (see [`KU_DONE_FEATURE`]).
pub fn ku_marks_done(ku: &Program) -> bool {
    ku.segments.iter().any(|s| {
        s.data
            .windows(KU_DONE_FEATURE.len())
            .any(|w| w == KU_DONE_FEATURE)
    })
}

/// `ku`, the kernel updater of the P/ECE SDK (`sysdev/ku`), rebuilt with the LLVM S1C33 toolchain from
/// the sources in `firmware/ku`.
pub const BUNDLED_KU: &[u8] = include_bytes!("../firmware/ku.elf");

/// The bundled `ku` ([`BUNDLED_KU`]).
pub fn bundled_ku() -> Program {
    Program::parse(BUNDLED_KU).expect("the bundled ku is a valid ELF")
}

/// Which parts of a PFI image to write to a device. The emergency kernel in the first two sectors is
/// never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageParts {
    /// The system area: kernel and fonts, from [`update::SYSTEM_TOP`] to the PFFS (written by `ku`).
    pub system: bool,
    /// The PFFS area (written with the kernel's flash commands).
    pub pffs: bool,
}

/// The system area of a PFI image (from [`update::SYSTEM_TOP`] up to the PFFS).
pub fn image_system_area(pfi: &PfiImage) -> &[u8] {
    let si = pfi.sysinfo();
    &pfi.data()[(update::SYSTEM_TOP - FLASH_TOP) as usize..(si.pffs_top - FLASH_TOP) as usize]
}

/// The PFFS area of a PFI image.
pub fn image_pffs_area(pfi: &PfiImage) -> &[u8] {
    let si = pfi.sysinfo();
    &pfi.data()[(si.pffs_top - FLASH_TOP) as usize..(si.pffs_end - FLASH_TOP) as usize]
}

/// Check that `parts` of `pfi` can be written to the device.
pub fn check_image_write(piece: &Piece, pfi: &PfiImage, parts: ImageParts) -> Result<()> {
    check_layout(piece.sysinfo(), pfi, parts)
}

fn check_layout(dev: &SystemInfo, pfi: &PfiImage, parts: ImageParts) -> Result<()> {
    let img = pfi.sysinfo();
    img.validate()?;
    let mismatch = |m: String| Err(Error::LayoutMismatch(m));
    if img.pffs_top < update::SYSTEM_TOP {
        return mismatch("the PFFS of the image overlaps the emergency kernel".into());
    }
    if parts.system {
        let sys = image_system_area(pfi);
        if sys.get(8..28) != Some(b"Piece Kernel Program".as_slice()) {
            return mismatch("the image has no kernel at 0xc02000".into());
        }
    }
    if dev.is_emergency_kernel() {
        // The emergency kernel has no flash commands and does not report the flash layout.
        if parts.pffs {
            return mismatch(
                "the emergency kernel cannot write the PFFS; write the system area first, then the PFFS \
                 with the normal kernel"
                    .into(),
            );
        }
        return Ok(());
    }
    if dev.flash_size() != img.flash_size() {
        return mismatch(format!(
            "{} KiB flash in the image, {} KiB on the device",
            img.flash_size() / 1024,
            dev.flash_size() / 1024
        ));
    }
    if (dev.pffs_top, dev.pffs_end) != (img.pffs_top, img.pffs_end) {
        return mismatch(format!(
            "the PFFS is at 0x{:06x}-0x{:06x} in the image, 0x{:06x}-0x{:06x} on the device",
            img.pffs_top, img.pffs_end, dev.pffs_top, dev.pffs_end
        ));
    }
    Ok(())
}

/// What [`finish_system_update`] is doing, for progress messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    /// Still waiting, `secs` seconds after the update was started.
    Waiting { secs: u64 },
    /// The connection stopped responding (ku writes with interrupts disabled, or the device restarts).
    Lost,
    /// The device was opened again after it was lost.
    Reconnected,
    /// The device is listed but cannot be opened. `reset` tells whether its USB port was reset to make the
    /// host enumerate it again (not possible with WinUSB on Windows). Unplugging and plugging the device in
    /// again has the same effect; the wait goes on.
    NotResponding { error: String, reset: bool },
    /// The flash was read back but still differs from the image, from this address on.
    Differs { addr: u32 },
}

/// Wait until `ku` has written a system area update and check the result by reading it back.
///
/// Reading back alone cannot tell that `ku` is done when the flash already held the same data (a forced
/// write). So when the kernel is rewritten, the device must also have restarted (the connection was lost
/// and opened again); otherwise a `ku` that [marks the image](KU_DONE_FEATURE) must have marked it.
///
/// `piece` is the connection used to start the update; when the device resets, the connection is lost
/// and the device at the same USB `location` is opened again. `expected` is the data of `update.addr`.
/// `event` receives progress. Returns the connection to use afterwards.
pub fn finish_system_update(
    piece: Piece,
    update: &SystemUpdate,
    expected: &[u8],
    timeout: Duration,
    mut event: impl FnMut(UpdateEvent),
) -> Result<Piece> {
    /// Failed attempts to open a listed device before its port is reset.
    const OPEN_TRIES_BEFORE_RESET: u32 = 3;

    let location = piece.location().to_string();
    let start = std::time::Instant::now();
    let mut buf = vec![0u8; expected.len()];
    let mut connected = Some(piece);
    let mut failed_opens = 0;
    let mut last_diff = None;
    let mut last_open_error = None;
    // The connection used now was opened after the device restarted.
    let mut restarted = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        event(UpdateEvent::Waiting {
            secs: start.elapsed().as_secs(),
        });
        if connected.is_none() {
            let listed = list_devices()
                .ok()
                .and_then(|l| select_device(l, Some(&location)).ok());
            if let Some(entry) = listed {
                match Piece::open(&entry) {
                    Ok(p) => {
                        event(UpdateEvent::Reconnected);
                        restarted = true;
                        failed_opens = 0;
                        last_open_error = None;
                        connected = Some(p);
                    }
                    Err(e) => {
                        failed_opens += 1;
                        if failed_opens % OPEN_TRIES_BEFORE_RESET == 0 {
                            let reset = entry
                                .info
                                .open()
                                .wait()
                                .is_ok_and(|dev| dev.reset().wait().is_ok());
                            let error = error_chain(&e);
                            if last_open_error.as_ref() != Some(&error) {
                                last_open_error = Some(error.clone());
                                event(UpdateEvent::NotResponding { error, reset });
                            }
                        }
                    }
                }
            }
        }
        if let Some(p) = connected.as_mut() {
            let finished = if update.resets {
                Ok(restarted)
            } else if update.marks_done {
                let mut mark = [0u8; 1];
                p.read_mem(update::IMAGE_ADDR, &mut mark)
                    .map(|()| mark[0] == KU_DONE_MARK)
            } else {
                Ok(true)
            };
            match finished.and_then(|f| p.read_mem(update.addr.start, &mut buf).map(|()| f)) {
                Ok(false) => {}
                Ok(true) if buf == expected => {
                    let mut piece = connected.take().unwrap();
                    // After a reset the kernel may report a different SYSTEMINFO.
                    piece.refresh_version()?;
                    return Ok(piece);
                }
                Ok(true) => {
                    let first = buf.iter().zip(expected).position(|(a, b)| a != b).unwrap_or(0);
                    let addr = update.addr.start + (first / SECTOR_SIZE * SECTOR_SIZE) as u32;
                    if last_diff != Some(addr) {
                        last_diff = Some(addr);
                        event(UpdateEvent::Differs { addr });
                    }
                }
                Err(_) => {
                    event(UpdateEvent::Lost);
                    connected = None;
                }
            }
        }
        if start.elapsed() > timeout {
            return Err(Error::UpdateNotConfirmed);
        }
    }
}

/// An error with its causes, on one line.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

impl std::fmt::Display for UpdateEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateEvent::Waiting { secs } => write!(f, "waiting for ku… {secs} s"),
            UpdateEvent::Lost => write!(f, "the P/ECE stopped responding (writing or restarting)"),
            UpdateEvent::Reconnected => write!(f, "reconnected to the P/ECE"),
            UpdateEvent::NotResponding { error, reset } => {
                write!(f, "the P/ECE is connected but cannot be opened: {error}")?;
                if *reset {
                    write!(f, " (its USB port was reset)")
                } else {
                    write!(f, " — unplug the USB cable and plug it in again")
                }
            }
            UpdateEvent::Differs { addr } => {
                write!(f, "the flash still differs from the image at 0x{addr:06x}")
            }
        }
    }
}

/// A connected P/ECE, not opened yet.
///
/// The kernel reports no USB serial number, so devices can only be told apart by where they are plugged in.
#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub info: nusb::DeviceInfo,
    location: String,
}

impl DeviceEntry {
    /// The USB port path, such as `3-1.4` (bus 3, port 1, then port 4 of a hub). It stays the same while the
    /// device is plugged into the same port, also across reconnects and reboots of the P/ECE.
    pub fn location(&self) -> String {
        self.location.clone()
    }
}

/// Short numbers for USB buses. A bus ID that is a number (Linux) is used as it is; other IDs (on Windows,
/// the long instance path of the root hub) are numbered from 1 in sorted order, which stays the same as
/// long as the USB controllers of the PC do not change.
fn bus_numbers(ids: impl IntoIterator<Item = String>) -> std::collections::BTreeMap<String, String> {
    let mut ids: Vec<String> = ids.into_iter().collect();
    ids.sort();
    ids.dedup();
    if ids.iter().all(|id| id.parse::<u32>().is_ok()) {
        return ids.into_iter().map(|id| (id.clone(), id)).collect();
    }
    ids.into_iter()
        .enumerate()
        .map(|(i, id)| (id, (i + 1).to_string()))
        .collect()
}

fn location_string(bus: &str, ports: &[u8]) -> String {
    let ports: Vec<String> = ports.iter().map(|p| p.to_string()).collect();
    format!("{bus}-{}", ports.join("."))
}

/// List connected P/ECE devices, sorted by location so that the numbering is stable.
pub fn list_devices() -> Result<Vec<DeviceEntry>> {
    let infos: Vec<nusb::DeviceInfo> = nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .collect();
    // Number the buses of the whole system, so that a bus keeps its number whatever is plugged in.
    let mut ids: Vec<String> = match nusb::list_buses().wait() {
        Ok(buses) => buses.map(|b| b.bus_id().to_string()).collect(),
        Err(_) => Vec::new(),
    };
    ids.extend(infos.iter().map(|d| d.bus_id().to_string()));
    let numbers = bus_numbers(ids);
    let mut list: Vec<DeviceEntry> = infos
        .into_iter()
        .map(|info| DeviceEntry {
            location: location_string(&numbers[info.bus_id()], info.port_chain()),
            info,
        })
        .collect();
    list.sort_by_key(|d| {
        (
            d.location.split('-').next().and_then(|b| b.parse::<u32>().ok()),
            d.info.port_chain().to_vec(),
        )
    });
    Ok(list)
}

/// Pick a device by its number in [`list_devices`] (`0`, `#1`, ...) or by its location (`3-1.4`).
/// Without a selector, the only connected device is used; more than one is an error, so that a command
/// is never sent to the wrong device.
pub fn select_device(list: Vec<DeviceEntry>, selector: Option<&str>) -> Result<DeviceEntry> {
    let locations: Vec<String> = list.iter().map(DeviceEntry::location).collect();
    let ix = select_index(&locations, selector)?;
    Ok(list.into_iter().nth(ix).unwrap())
}

fn select_index(locations: &[String], selector: Option<&str>) -> Result<usize> {
    match (locations.len(), selector) {
        (0, _) => Err(Error::NotFound),
        (1, None) => Ok(0),
        (n, None) => Err(Error::Ambiguous(n)),
        (_, Some(sel)) => {
            let by_index = sel.strip_prefix('#').unwrap_or(sel).parse::<usize>().ok();
            locations
                .iter()
                .position(|l| l == sel)
                .or(by_index.filter(|&i| i < locations.len()))
                .ok_or_else(|| Error::NoMatch(sel.to_string()))
        }
    }
}

/// A connected P/ECE.
pub struct Piece {
    device: nusb::Device,
    ep_out: nusb::Endpoint<Bulk, Out>,
    ep_in: nusb::Endpoint<Bulk, In>,
    sysinfo: SystemInfo,
    /// Nesting depth of begin_update/end_update (the application is stopped while it is non-zero)
    stop_depth: u32,
    location: String,
}

impl Piece {
    /// Open the P/ECE chosen by `selector` (see [`select_device`]).
    pub fn open_selected(selector: Option<&str>) -> Result<Self> {
        Self::open(&select_device(list_devices()?, selector)?)
    }

    pub fn open(entry: &DeviceEntry) -> Result<Self> {
        let info = &entry.info;
        let location = entry.location();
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
            location,
        };
        piece.refresh_version()?;
        Ok(piece)
    }

    /// The USB port path (see [`DeviceEntry::location`]).
    pub fn location(&self) -> &str {
        &self.location
    }

    pub fn sysinfo(&self) -> &SystemInfo {
        &self.sysinfo
    }

    pub fn bios_version(&self) -> u16 {
        self.sysinfo.bios_ver
    }

    /// Whether the device runs the emergency kernel (in the first two sectors). The PFFS is not available then.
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
        // The default is 500 ms, as in pieceif. Large transfers get proportionally more time.
        Duration::from_millis(500 + (len / 1024) as u64 * 10)
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        let c = self
            .ep_out
            .transfer_blocking(data.to_vec().into(), Self::timeout_for(data.len()));
        c.status?;
        Ok(())
    }

    /// Receive up to `len` bytes. IN transfers must request a multiple of the maximum packet size, so the
    /// length is rounded up and the data up to the terminating short packet is returned.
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

    /// Fetch the version information (SYSTEMINFO) again.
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

    /// Read memory of the device (SRAM, flash, ...).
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

    /// Write memory of the device (SRAM). The flash cannot be written this way.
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

    /// Start execution at `addr`.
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

    /// Stop the running application.
    pub fn app_stop(&mut self) -> Result<()> {
        self.app_ctrl(3, 0, "stop")
    }

    /// (Re)start the application.
    pub fn app_start(&mut self) -> Result<()> {
        self.app_ctrl(1, 2, "start")
    }

    pub fn app_pause(&mut self, pause: bool) -> Result<()> {
        self.require(need::APP_PAUSE)?;
        self.cmd_w(&[cmd::APP_PAUSE, pause as u8], &[])
    }

    /// Erase one flash sector (performed by a routine the kernel copies into internal RAM).
    fn flash_erase(&mut self, addr: u32) -> Result<()> {
        self.require(need::FLASH)?;
        let mut c = [0u8; 5];
        c[0] = cmd::FLASH_ERASE;
        c[1..5].copy_from_slice(&addr.to_le_bytes());
        let v = self.cmd_r_exact(&c, 2)?;
        let code = i16::from_le_bytes([v[0], v[1]]);
        if code != 0 {
            return Err(Error::FlashFailed {
                op: "erase",
                addr,
                code,
            });
        }
        Ok(())
    }

    /// Program `len` bytes from `src` in SRAM into the flash at `dst`.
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
                op: "write",
                addr: dst,
                code,
            });
        }
        Ok(())
    }

    /// Set the device's clock.
    pub fn set_rtc(&mut self, year: u16, mon: u8, day: u8, hour: u8, min: u8, sec: u8) -> Result<()> {
        self.require(need::RTC)?;
        let mut c = [0u8; 10];
        c[0] = cmd::RTC_SET;
        c[2..4].copy_from_slice(&year.to_le_bytes());
        c[4..10].copy_from_slice(&[mon, day, hour, min, sec, 0]);
        self.cmd_w(&c, &[])
    }

    /// Start address of the heap management area.
    pub fn heap_addr(&mut self) -> Result<u32> {
        self.require(need::HEAP)?;
        let v = self.cmd_r_exact(&[cmd::HEAP_ADDR], 4)?;
        Ok(u32::from_le_bytes(v[..4].try_into().unwrap()))
    }

    /// Capture the screen. Returns the level (0-3) of each of the 128x88 dots.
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

    /// Transfer a program (.srf or ELF) into SRAM. If `run` is set, start it as the application afterwards
    /// (like `ismWriteSrfFile` in isd).
    ///
    /// Every segment must lie within the SRAM reported by the device; writing elsewhere (internal RAM used
    /// by the kernel, I/O registers, ...) could crash it, so such programs are rejected before anything is
    /// sent.
    pub fn load_program(&mut self, program: &Program, run: bool) -> Result<()> {
        let si = self.sysinfo;
        if si.sram_end > si.sram_top {
            for seg in &program.segments {
                if seg.addr < si.sram_top || seg.end() > si.sram_end as u64 {
                    return Err(Error::OutsideSram {
                        addr: seg.addr,
                        len: seg.data.len(),
                        sram_top: si.sram_top,
                        sram_end: si.sram_end,
                    });
                }
            }
        }
        if !self.is_emergency_kernel() {
            self.app_stop()?;
        }
        for seg in &program.segments {
            self.write_mem(seg.addr, &seg.data)?;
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

    /// Bring the PFFS area of the device to `data` (the contents of `pffs_top..pffs_end`), sector by sector.
    /// Sectors that are already the same are not touched and blank sectors are not erased, unless `force`
    /// is set: then every sector is erased and written again.
    pub fn write_pffs_area(
        &mut self,
        data: &[u8],
        force: bool,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<WearStats> {
        let si = self.sysinfo;
        let len = (si.pffs_end - si.pffs_top) as usize;
        if data.len() != len {
            return Err(Error::LayoutMismatch(format!(
                "the image has a {} KiB PFFS area, the device {} KiB",
                data.len() / 1024,
                len / 1024
            )));
        }
        let mut wear = WearStats::default();
        self.begin_update()?;
        let result = (|| {
            for (i, chunk) in data.chunks(SECTOR_SIZE).enumerate() {
                let addr = si.pffs_top + (i * SECTOR_SIZE) as u32;
                wear.record(if force {
                    rewrite_sector(self, addr, chunk)?
                } else {
                    update_sector(self, addr, chunk)?
                });
                progress((i + 1) * SECTOR_SIZE, len);
            }
            Ok::<_, Error>(())
        })();
        let end = self.end_update();
        result?;
        end?;
        Ok(wear)
    }

    /// Start rewriting the system area (kernel and fonts, from [`update::SYSTEM_TOP`]) with `data`, using
    /// the updater program `ku` (`ku.srf` of the P/ECE SDK).
    ///
    /// Only the span of sectors that differ from the device is sent, because `ku` erases every sector it
    /// writes. Returns `None` when nothing differs. With `force`, the whole system area is sent even when it
    /// is the same. Otherwise `ku` is running when this returns: it asks
    /// for the A button (or waits 10 seconds), writes the flash and, when the kernel was rewritten, resets
    /// the device, which then reconnects to USB.
    pub fn start_system_update(
        &mut self,
        data: &[u8],
        ku: &Program,
        force: bool,
    ) -> Result<Option<SystemUpdate>> {
        let span = if force {
            0..data.len()
        } else {
            let mut current = vec![0u8; data.len()];
            self.read_mem(update::SYSTEM_TOP, &mut current)?;
            let Some(span) = update::changed_span(&current, data) else {
                return Ok(None);
            };
            span
        };
        let top = update::SYSTEM_TOP + span.start as u32;
        let mut image = update::pack_image(top, &data[span.clone()]);
        // The bundled ku refuses images without this mark (it is meant only for pfiedit).
        update::mark_for_pfiedit_ku(&mut image);
        if image.len() > update::IMAGE_MAX {
            return Err(Error::ImageTooLarge {
                len: image.len(),
                max: update::IMAGE_MAX,
            });
        }
        for seg in &ku.segments {
            if seg.end() > update::IMAGE_ADDR as u64 {
                return Err(Error::BadUpdater(format!(
                    "it overlaps the image area at 0x{:06x}",
                    update::IMAGE_ADDR
                )));
            }
        }
        if !self.is_emergency_kernel() {
            self.app_stop()?;
        }
        self.write_mem(update::IMAGE_ADDR, &image)?;
        // The emergency kernel does not report the application status, so starting ku is not confirmed.
        match self.load_program(ku, true) {
            Err(Error::AppControlTimeout(_)) if self.is_emergency_kernel() => {}
            r => r?,
        }
        Ok(Some(SystemUpdate {
            addr: top..update::SYSTEM_TOP + span.end as u32,
            image_len: image.len(),
            resets: top < update::KERNEL_END,
            marks_done: ku_marks_done(ku),
        }))
    }

    /// Read the whole flash (to dump it into a PFI). `progress` receives the bytes read so far and the total.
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

    /// Only sectors in the PFFS area can be erased. The kernel area is not rewritten with these commands
    /// because the kernel runs from it (kernel updates use a separate procedure with ku).
    fn erase_sector(&mut self, addr: u32) -> piece_core::Result<()> {
        self.check_pffs_range(addr, SECTOR_SIZE)?;
        if (addr - FLASH_TOP) as usize % SECTOR_SIZE != 0 {
            return Err(piece_core::Error::Unaligned(addr));
        }
        self.require(need::PFFS)?;
        Ok(self.flash_erase(addr)?)
    }

    /// Send the data to the SRAM work area, then let the kernel program it into the flash.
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
        let (addr, data) = halfword_span(addr, data);
        self.write_mem(FLASH_STAGING, &data)?;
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

/// Widen `data` at `addr` to whole 16-bit halfwords for pceFlashWrite, padding with 0xff (the erased state).
///
/// The kernel's pceFlashWrite programs halfwords: it rounds the length up (`len++; len >>= 1;`) and writes
/// through a halfword pointer. An odd length therefore programs one byte past the end of the staged data,
/// whatever stale byte happens to sit in the SRAM work area, and an odd address is not halfword aligned.
/// Programming 0xff leaves a flash byte unchanged, so the padding is harmless. Sectors are even-sized and
/// even-aligned, so the widened span never leaves the sector of the original one.
fn halfword_span(addr: u32, data: &[u8]) -> (u32, Cow<'_, [u8]>) {
    let head = (addr & 1) as usize;
    let tail = (head + data.len()) & 1;
    if head == 0 && tail == 0 {
        return (addr, Cow::Borrowed(data));
    }
    let mut buf = Vec::with_capacity(head + data.len() + tail);
    buf.resize(head, 0xff);
    buf.extend_from_slice(data);
    buf.resize(head + data.len() + tail, 0xff);
    (addr - head as u32, Cow::Owned(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(size: piece_core::FlashSize) -> PfiImage {
        let mut all = vec![0u8; 64];
        all[8..28].copy_from_slice(b"Piece Kernel Program");
        PfiImage::from_all_bin(&all, size).unwrap()
    }

    #[test]
    fn halfword_span_pads_to_whole_halfwords() {
        let even = [1u8, 2, 3, 4];
        let (addr, data) = halfword_span(0xc2_8000, &even);
        assert_eq!(addr, 0xc2_8000);
        assert!(matches!(data, Cow::Borrowed(_)));
        assert_eq!(&*data, &even);
        // odd length: the byte the kernel programs past the end is the erased state
        let (addr, data) = halfword_span(0xc2_8000, &[1, 2, 3]);
        assert_eq!((addr, &*data), (0xc2_8000, &[1, 2, 3, 0xff][..]));
        // the last byte of a sector (4095 bytes from the start)
        let sector = vec![0u8; SECTOR_SIZE - 1];
        let (addr, data) = halfword_span(0xc2_8000, &sector);
        assert_eq!((addr, data.len()), (0xc2_8000, SECTOR_SIZE));
        assert_eq!(data[SECTOR_SIZE - 1], 0xff);
        // odd address: aligned down, padded in front (and behind when needed)
        let (addr, data) = halfword_span(0xc2_8fff, &[7]);
        assert_eq!((addr, &*data), (0xc2_8ffe, &[0xff, 7][..]));
        let (addr, data) = halfword_span(0xc2_8001, &[7, 8]);
        assert_eq!((addr, &*data), (0xc2_8000, &[0xff, 7, 8, 0xff][..]));
    }

    #[test]
    fn bundled_ku_fits_below_the_image() {
        let ku = bundled_ku();
        let head = &ku.segments[0];
        assert_eq!(head.addr, 0x100000);
        // pceAPPHEAD signature APPSIG_OLD ('iSmA'), as in the SDK's ku
        assert_eq!(&head.data[..4], b"iSmA");
        assert!(ku.segments.iter().all(|s| s.end() <= update::IMAGE_ADDR as u64));
    }

    #[test]
    fn bundled_ku_marks_the_image_when_done() {
        assert!(ku_marks_done(&bundled_ku()));
        // A ku without the feature string (like the SDK's ku.srf) does not.
        let mut ku = bundled_ku();
        for s in &mut ku.segments {
            for w in 0..s.data.len().saturating_sub(KU_DONE_FEATURE.len() - 1) {
                if s.data[w..].starts_with(KU_DONE_FEATURE) {
                    s.data[w] = b'?';
                }
            }
        }
        assert!(!ku_marks_done(&ku));
    }

    #[test]
    fn image_layout_checks() {
        use piece_core::FlashSize;
        let both = ImageParts {
            system: true,
            pffs: true,
        };
        let pfi = image(FlashSize::K512);
        let dev = *pfi.sysinfo();
        assert!(check_layout(&dev, &pfi, both).is_ok());
        assert_eq!(
            image_system_area(&pfi).len(),
            (dev.pffs_top - update::SYSTEM_TOP) as usize
        );
        assert_eq!(
            image_pffs_area(&pfi).len(),
            (dev.pffs_end - dev.pffs_top) as usize
        );
        // a 2 MiB image on a 512 KiB device
        assert!(matches!(
            check_layout(&dev, &image(FlashSize::M2), both),
            Err(Error::LayoutMismatch(_))
        ));
        // the emergency kernel: system area only
        let mut emergency = dev;
        emergency.bios_ver = SystemInfo::EMERGENCY_BIOS_VER;
        let system = ImageParts {
            system: true,
            pffs: false,
        };
        assert!(check_layout(&emergency, &image(FlashSize::M2), system).is_ok());
        assert!(check_layout(&emergency, &pfi, both).is_err());
        // no kernel in the image
        let mut bytes = pfi.to_bytes();
        let off = bytes.len() - pfi.data().len() + 0x2000 + 8;
        bytes[off] = b'X';
        let broken = PfiImage::from_bytes(&bytes).unwrap();
        assert!(check_layout(&dev, &broken, system).is_err());
        assert!(
            check_layout(
                &dev,
                &broken,
                ImageParts {
                    system: false,
                    pffs: true
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn short_bus_numbers() {
        let linux = bus_numbers(["3".to_string(), "1".to_string()]);
        assert_eq!(linux["3"], "3");
        let windows = bus_numbers([
            r"PCIROOT(0)#PCI(0801)#PCI(0003)#USBROOT(0)".to_string(),
            r"PCIROOT(0)#PCI(0201)#PCI(0000)#USBROOT(0)".to_string(),
            r"PCIROOT(0)#PCI(0801)#PCI(0003)#USBROOT(0)".to_string(),
        ]);
        assert_eq!(windows[r"PCIROOT(0)#PCI(0201)#PCI(0000)#USBROOT(0)"], "1");
        assert_eq!(windows[r"PCIROOT(0)#PCI(0801)#PCI(0003)#USBROOT(0)"], "2");
        assert_eq!(location_string("2", &[1, 1]), "2-1.1");
    }

    #[test]
    fn device_selection() {
        let locs = ["1-2".to_string(), "3-1.4".to_string()];
        assert!(matches!(select_index(&[], None), Err(Error::NotFound)));
        assert_eq!(select_index(&locs[..1], None).unwrap(), 0);
        assert!(matches!(select_index(&locs, None), Err(Error::Ambiguous(2))));
        assert_eq!(select_index(&locs, Some("1")).unwrap(), 1);
        assert_eq!(select_index(&locs, Some("#0")).unwrap(), 0);
        assert_eq!(select_index(&locs, Some("3-1.4")).unwrap(), 1);
        assert!(matches!(select_index(&locs, Some("2")), Err(Error::NoMatch(_))));
        assert!(matches!(select_index(&locs, Some("9-9")), Err(Error::NoMatch(_))));
    }
}
