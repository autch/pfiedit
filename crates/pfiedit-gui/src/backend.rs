//! GUI-independent operations on what is open: a PFI image or a device connected via USB.
//!
//! Everything here is blocking (USB transfers can take seconds), so the GUI calls it from a background
//! thread through a shared [`Shared`] handle.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, bail};
use piece_core::fileset;
use piece_core::pex::{ICON_SIZE, PexInfo};
use piece_core::program::Program;
use piece_core::{Flash, Pffs, PfiImage, SECTOR_SIZE, SystemInfo, WearStats, suggest_name, validate_name};
use piece_usb::{DeviceEntry, ImageParts, Piece};

/// What is open.
pub enum Source {
    Image { path: PathBuf, pfi: PfiImage },
    Device(OpenDevice),
}

/// USB locations of the devices open in this process (each window can have one open).
static OPEN_DEVICES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A device opened by one of the windows. It is marked as in use until dropped.
pub struct OpenDevice(Option<Box<Piece>>);

impl OpenDevice {
    fn new(piece: Piece) -> Self {
        OPEN_DEVICES.lock().unwrap().insert(piece.location().to_string());
        OpenDevice(Some(Box::new(piece)))
    }

    fn piece(&self) -> &Piece {
        self.0.as_ref().expect("an open device has a connection")
    }

    fn piece_mut(&mut self) -> &mut Piece {
        self.0.as_mut().expect("an open device has a connection")
    }

    /// Take the connection out (the device stays marked as in use until it is wrapped again).
    fn take(mut self) -> Piece {
        *self.0.take().expect("an open device has a connection")
    }
}

impl Drop for OpenDevice {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            OPEN_DEVICES.lock().unwrap().remove(p.location());
        }
    }
}

/// A connected P/ECE that could be opened.
pub struct DeviceChoice {
    pub entry: DeviceEntry,
    /// Already open in another window of this process.
    pub in_use: bool,
}

/// List connected P/ECEs, marking those already open in this process.
pub fn devices() -> Result<Vec<DeviceChoice>> {
    let open = OPEN_DEVICES.lock().unwrap();
    Ok(piece_usb::list_devices()?
        .into_iter()
        .map(|entry| DeviceChoice {
            in_use: open.contains(&entry.location()),
            entry,
        })
        .collect())
}

/// The open source, shared between the UI thread and background tasks.
pub type Shared = Arc<Mutex<Option<Source>>>;

impl Source {
    pub fn open_image(path: &Path) -> Result<Self> {
        let pfi = PfiImage::load(path).with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Source::Image {
            path: path.to_path_buf(),
            pfi,
        })
    }

    pub fn connect(entry: &DeviceEntry) -> Result<Self> {
        Ok(Source::Device(OpenDevice::new(Piece::open(entry)?)))
    }

    fn flash(&mut self) -> &mut dyn Flash {
        match self {
            Source::Image { pfi, .. } => pfi,
            Source::Device(d) => d.piece_mut(),
        }
    }

    /// Short description for the window title and the pane header.
    pub fn describe(&self) -> String {
        match self {
            Source::Image { path, .. } => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            Source::Device(d) if d.piece().is_emergency_kernel() => {
                format!("P/ECE at USB {} (emergency kernel)", d.piece().location())
            }
            Source::Device(d) => format!("P/ECE at USB {}", d.piece().location()),
        }
    }

    pub fn is_device(&self) -> bool {
        matches!(self, Source::Device(_))
    }

    /// USB location of an open device.
    pub fn location(&self) -> Option<String> {
        match self {
            Source::Device(d) => Some(d.piece().location().to_string()),
            Source::Image { .. } => None,
        }
    }

    /// Changes to a PFI image are saved right away, so that an image behaves like a device.
    fn save(&mut self) -> Result<()> {
        if let Source::Image { path, pfi } = self
            && pfi.is_modified()
        {
            pfi.save(&*path)
                .with_context(|| format!("cannot save {}", path.display()))?;
        }
        Ok(())
    }
}

/// A row of the PFFS listing.
#[derive(Clone)]
pub struct FileRow {
    pub name: String,
    pub size: u32,
    /// Title of a .pex.
    pub title: Option<String>,
    /// Icon of a .pex as a 32x32 BMP.
    pub icon_bmp: Option<Arc<Vec<u8>>>,
}

/// Everything the UI shows about the open source.
#[derive(Clone)]
pub struct Snapshot {
    pub description: String,
    pub is_device: bool,
    /// USB location of an open device.
    pub location: Option<String>,
    pub sysinfo: SystemInfo,
    pub files: Vec<FileRow>,
    pub free_sectors: usize,
    pub capacity_sectors: usize,
    pub free_entries: usize,
    /// Why the PFFS cannot be shown (unformatted, emergency kernel, ...).
    pub pffs_error: Option<String>,
}

/// Read the listing, including .pex titles and icons.
pub fn snapshot(src: &mut Source) -> Snapshot {
    let description = src.describe();
    let is_device = src.is_device();
    let location = src.location();
    let sysinfo = *src.flash().sysinfo();
    let mut snap = Snapshot {
        description,
        is_device,
        location,
        sysinfo,
        files: Vec::new(),
        free_sectors: 0,
        capacity_sectors: 0,
        free_entries: 0,
        pffs_error: None,
    };
    if sysinfo.is_emergency_kernel() {
        snap.pffs_error =
            Some("The device is running the emergency kernel; the PFFS is not available.".into());
        return snap;
    }
    let mut pffs = match Pffs::open(src.flash()) {
        Ok(p) => p,
        Err(e) => {
            snap.pffs_error = Some(e.to_string());
            return snap;
        }
    };
    snap.free_sectors = pffs.free_sectors();
    snap.capacity_sectors = pffs.capacity_sectors();
    snap.free_entries = pffs.free_entries();
    for f in pffs.files() {
        let info = f
            .name
            .ends_with(".pex")
            .then(|| pffs.read_file_head(&f.name, SECTOR_SIZE).ok())
            .flatten()
            .and_then(|head| PexInfo::parse(&head).ok());
        snap.files.push(FileRow {
            title: info.as_ref().and_then(|i| i.title.clone()),
            icon_bmp: info.as_ref().and_then(|i| i.icon.as_ref()).map(|icon| {
                Arc::new(gray_bmp(
                    &upscale(&icon.to_gray8(), ICON_SIZE, ICON_SCALE),
                    ICON_SIZE * ICON_SCALE,
                ))
            }),
            name: f.name,
            size: f.size,
        });
    }
    snap
}

/// Result of an operation, shown in the status bar.
pub struct Report {
    pub message: String,
    pub wear: WearStats,
}

fn wear_suffix(w: &WearStats) -> String {
    format!(
        " — sectors: {} erased, {} programmed, {} unchanged",
        w.erased, w.programmed_only, w.unchanged
    )
}

impl Report {
    pub fn status_line(&self, is_device: bool) -> String {
        if is_device {
            format!("{}{}", self.message, wear_suffix(&self.wear))
        } else {
            self.message.clone()
        }
    }
}

/// Write PC files into the PFFS in one batch. File sets (`.pfs`) are replaced with the files they list,
/// directories are skipped and names are fixed when needed.
pub fn write_files(src: &mut Source, paths: &[PathBuf]) -> Result<Report> {
    let sets: Vec<String> = paths
        .iter()
        .filter(|p| fileset::is_file_set(p))
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let paths = fileset::expand_file_sets(paths)?;
    let mut jobs = Vec::new();
    let mut renamed = Vec::new();
    for path in &paths {
        if path.is_dir() {
            continue;
        }
        let host = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = if validate_name(&host).is_ok() {
            host.clone()
        } else {
            let fixed =
                suggest_name(&host).with_context(|| format!("{host}: cannot make a valid PFFS name"))?;
            renamed.push(format!("{host} → {fixed}"));
            fixed
        };
        let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        jobs.push((name, data));
    }
    if jobs.is_empty() {
        bail!("no files to write");
    }
    let wear = {
        let mut pffs = Pffs::open(src.flash())?;
        // Fail before writing anything if the files need more sectors or directory entries than are free.
        pffs.check_fit(jobs.iter().map(|(n, d)| (n.as_str(), d.len())))?;
        pffs.batch(|b| {
            for (name, data) in &jobs {
                b.write_file(name, data)?;
            }
            Ok(())
        })?;
        pffs.wear_stats()
    };
    src.save()?;
    let mut message = format!("Wrote {} file(s)", jobs.len());
    if !sets.is_empty() {
        message.push_str(&format!(" from {}", sets.join(", ")));
    }
    if !renamed.is_empty() {
        message.push_str(&format!(" (renamed: {})", renamed.join(", ")));
    }
    Ok(Report { message, wear })
}

/// Write `parts` of a PFI image to the connected device: first the PFFS (with the kernel's flash commands),
/// then the system area with `ku`, waiting until ku has written it and the device is back.
pub fn write_image(
    slot: &mut Option<Source>,
    image: &Path,
    parts: ImageParts,
    ku: Option<&Path>,
    mut progress: impl FnMut(String),
) -> Result<Report> {
    let pfi = PfiImage::load(image).with_context(|| format!("cannot open {}", image.display()))?;
    let ku = match (parts.system, ku) {
        (false, _) => None,
        (true, None) => Some(piece_usb::bundled_ku()),
        (true, Some(p)) => {
            let data = std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?;
            Some(Program::parse(&data).with_context(|| format!("cannot load {}", p.display()))?)
        }
    };
    let Some(Source::Device(dev)) = slot.as_mut() else {
        bail!("connect a P/ECE first");
    };
    piece_usb::check_image_write(dev.piece(), &pfi, parts)?;

    let mut done = Vec::new();
    let mut wear = WearStats::default();
    if parts.pffs {
        wear = dev
            .piece_mut()
            .write_pffs_area(piece_usb::image_pffs_area(&pfi), |done, total| {
                progress(format!(
                    "Writing the PFFS… {} / {} KiB",
                    done / 1024,
                    total / 1024
                ))
            })?;
        done.push("PFFS");
    }
    if let Some(ku) = ku {
        let system = piece_usb::image_system_area(&pfi);
        match dev.piece_mut().start_system_update(system, &ku)? {
            None => done.push("system area (unchanged)"),
            Some(u) => {
                progress("ku is running: press A on the P/ECE (or wait 10 s)".into());
                let off = (u.addr.start - piece_core::update::SYSTEM_TOP) as usize;
                let expected = &system[off..off + (u.addr.end - u.addr.start) as usize];
                let Some(Source::Device(dev)) = slot.take() else {
                    unreachable!()
                };
                let piece = dev.take();
                let location = piece.location().to_string();
                let result = piece_usb::finish_system_update(piece, &u, expected, UPDATE_TIMEOUT, |e| {
                    progress(match e {
                        piece_usb::UpdateEvent::Waiting { secs } if secs <= 10 => {
                            format!("ku is running: press A on the P/ECE (or wait 10 s) — {secs} s")
                        }
                        piece_usb::UpdateEvent::Waiting { secs } => {
                            format!("Waiting for ku to write the flash and restart the P/ECE… {secs} s")
                        }
                        e => e.to_string(),
                    })
                });
                OPEN_DEVICES.lock().unwrap().remove(&location);
                *slot = Some(Source::Device(OpenDevice::new(result?)));
                done.push("system area");
            }
        }
    }
    Ok(Report {
        message: format!(
            "Wrote {} of {}",
            done.join(" and "),
            image.file_name().unwrap_or_default().to_string_lossy()
        ),
        wear,
    })
}

/// How long to wait for ku (it waits up to 10 seconds for the A button, then writes and resets).
const UPDATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Copy PFFS files into a PC directory.
pub fn extract(src: &mut Source, names: &[String], dir: &Path) -> Result<Report> {
    let mut pffs = Pffs::open(src.flash())?;
    for name in names {
        let data = pffs.read_file(name)?;
        let dest = dir.join(name);
        std::fs::write(&dest, data).with_context(|| format!("cannot write {}", dest.display()))?;
    }
    Ok(Report {
        message: format!("Copied {} file(s) to {}", names.len(), dir.display()),
        wear: WearStats::default(),
    })
}

/// Delete PFFS files in one batch.
pub fn delete(src: &mut Source, names: &[String]) -> Result<Report> {
    let wear = {
        let mut pffs = Pffs::open(src.flash())?;
        pffs.batch(|b| {
            for name in names {
                b.delete_file(name)?;
            }
            Ok(())
        })?;
        pffs.wear_stats()
    };
    src.save()?;
    Ok(Report {
        message: format!("Deleted {} file(s)", names.len()),
        wear,
    })
}

/// Icons are enlarged with nearest-neighbour sampling so that they stay sharp on HiDPI displays.
const ICON_SCALE: usize = 2;

fn upscale(gray: &[u8], size: usize, scale: usize) -> Vec<u8> {
    let big = size * scale;
    (0..big * big)
        .map(|i| gray[(i / big / scale) * size + (i % big) / scale])
        .collect()
}

/// Encode an 8-bit grayscale square image as an uncompressed 24-bit BMP.
fn gray_bmp(gray: &[u8], size: usize) -> Vec<u8> {
    let row = size * 3;
    let pad = (4 - row % 4) % 4;
    let image_len = (row + pad) * size;
    let mut b = Vec::with_capacity(54 + image_len);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&((54 + image_len) as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(size as i32).to_le_bytes());
    b.extend_from_slice(&(size as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&(image_len as u32).to_le_bytes());
    b.extend_from_slice(&[0; 16]);
    // BMP rows are stored bottom-up.
    for y in (0..size).rev() {
        for &v in &gray[y * size..(y + 1) * size] {
            b.extend_from_slice(&[v, v, v]);
        }
        b.extend(std::iter::repeat_n(0, pad));
    }
    b
}

/// A file or directory in the PC pane.
#[derive(Clone)]
pub struct PcEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

/// List a PC directory: directories first, then files, each sorted by name. Hidden entries are skipped.
pub fn list_dir(dir: &Path) -> Result<Vec<PcEntry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(e.path()) else {
            continue;
        };
        out.push(PcEntry {
            name,
            path: e.path(),
            is_dir: meta.is_dir(),
            size: meta.len(),
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upscale_nearest() {
        let g = [1, 2, 3, 4];
        assert_eq!(
            upscale(&g, 2, 2),
            [1, 1, 2, 2, 1, 1, 2, 2, 3, 3, 4, 4, 3, 3, 4, 4]
        );
    }

    #[test]
    fn bmp_layout() {
        let gray: Vec<u8> = (0..32 * 32).map(|i| (i % 256) as u8).collect();
        let bmp = gray_bmp(&gray, 32);
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(bmp.len(), 54 + 32 * 32 * 3);
        // first stored row is the bottom row (y = 31)
        assert_eq!(bmp[54], gray[31 * 32]);
    }
}
