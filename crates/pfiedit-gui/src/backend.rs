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
    /// Path of an open PFI image.
    pub path: Option<PathBuf>,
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
    let path = match src {
        Source::Image { path, .. } => Some(path.clone()),
        Source::Device(_) => None,
    };
    let sysinfo = *src.flash().sysinfo();
    let mut snap = Snapshot {
        description,
        is_device,
        location,
        path,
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
        let (title, icon_bmp) = f
            .name
            .ends_with(".pex")
            .then(|| pffs.read_file_head(&f.name, SECTOR_SIZE).ok())
            .flatten()
            .map(|head| pex_title_and_icon(&head))
            .unwrap_or_default();
        snap.files.push(FileRow {
            title,
            icon_bmp,
            name: f.name,
            size: f.size,
        });
    }
    snap
}

/// The title and the icon (as a BMP) of a .pex, from the beginning of the file.
fn pex_title_and_icon(head: &[u8]) -> (Option<String>, Option<Arc<Vec<u8>>>) {
    let Ok(info) = PexInfo::parse(head) else {
        return (None, None);
    };
    let icon = info.icon.as_ref().map(|icon| {
        Arc::new(gray_bmp(
            &upscale(&icon.to_gray8(), ICON_SIZE, ICON_SCALE),
            ICON_SIZE * ICON_SCALE,
        ))
    });
    (info.title, icon)
}

/// Read the beginning of a PC file (enough for the header, title and icon of a .pex).
fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(SECTOR_SIZE);
    std::fs::File::open(path)?
        .take(SECTOR_SIZE as u64)
        .read_to_end(&mut head)?;
    Ok(head)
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

/// PC files to write, gathered from what was dropped or chosen.
pub struct PcFiles {
    /// The files, in order. Files of a dropped folder and of a file set are listed one by one.
    pub files: Vec<PathBuf>,
    /// Names of the file sets (`.pfs`) that were replaced with the files they list.
    pub sets: Vec<String>,
    /// Names of the dropped folders.
    pub folders: Vec<String>,
}

/// Gather the files to write: a folder gives the files directly in it (not those in subfolders, and not
/// hidden ones; a `.pfs` in it is written as it is), a file set gives the files it lists.
pub fn collect_pc_files(paths: &[PathBuf]) -> Result<PcFiles> {
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut out = PcFiles {
        files: Vec::new(),
        sets: Vec::new(),
        folders: Vec::new(),
    };
    for path in paths {
        if path.is_dir() {
            out.files
                .extend(list_dir(path)?.into_iter().filter(|e| !e.is_dir).map(|e| e.path));
            out.folders.push(name(path));
        } else if fileset::is_file_set(path) {
            out.files
                .extend(fileset::expand_file_sets(std::slice::from_ref(path))?);
            out.sets.push(name(path));
        } else {
            out.files.push(path.clone());
        }
    }
    Ok(out)
}

/// Write PC files into the PFFS in one batch, fixing names when needed.
pub fn write_files(src: &mut Source, pc: &PcFiles) -> Result<Report> {
    let paths = &pc.files;
    let mut jobs = Vec::new();
    let mut renamed = Vec::new();
    for path in paths {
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
    let from: Vec<&str> = pc.folders.iter().chain(&pc.sets).map(String::as_str).collect();
    if !from.is_empty() {
        message.push_str(&format!(" from {}", from.join(", ")));
    }
    if !renamed.is_empty() {
        message.push_str(&format!(" (renamed: {})", renamed.join(", ")));
    }
    Ok(Report { message, wear })
}

/// What writing a PFI image would change on the connected device, found by reading the device.
#[derive(Clone)]
pub struct ImagePlan {
    /// Kernel version, flash size and files of the image.
    pub image_info: String,
    pub device_info: String,
    /// The system area: the range ku would rewrite (`None` when it is already the same), or why it cannot
    /// be written.
    pub system: std::result::Result<Option<std::ops::Range<u32>>, String>,
    /// The PFFS: sectors that differ and sectors in total, or why it cannot be written.
    pub pffs: std::result::Result<(usize, usize), String>,
}

/// Read the image and the device and work out what writing would change. Nothing is written.
pub fn plan_image_write(slot: &mut Option<Source>, image: &Path) -> Result<ImagePlan> {
    let pfi = PfiImage::load(image).with_context(|| format!("cannot open {}", image.display()))?;
    let Some(Source::Device(dev)) = slot.as_mut() else {
        bail!("connect a P/ECE first");
    };
    let si = *pfi.sysinfo();
    let files = Pffs::open(PfiImage::from_bytes(&pfi.to_bytes())?)
        .map(|p| format!("{} files", p.files().len()))
        .unwrap_or_else(|_| "no valid PFFS".into());
    let image_info = format!(
        "BIOS v{} ({:04}.{:02}.{:02}), {} KiB flash, {files}",
        SystemInfo::version_string(si.bios_ver),
        si.bios_date_ymd().0,
        si.bios_date_ymd().1,
        si.bios_date_ymd().2,
        si.flash_size() / 1024
    );
    let piece = dev.piece_mut();
    let device_info = format!(
        "USB {}, BIOS v{}{}",
        piece.location(),
        SystemInfo::version_string(piece.bios_version()),
        if piece.is_emergency_kernel() {
            " (emergency kernel)"
        } else {
            ""
        }
    );
    let check =
        |piece: &Piece, parts| piece_usb::check_image_write(piece, &pfi, parts).map_err(|e| e.to_string());
    let system = check(
        piece,
        ImageParts {
            system: true,
            pffs: false,
        },
    )
    .and_then(|()| {
        let data = piece_usb::image_system_area(&pfi);
        let mut current = vec![0u8; data.len()];
        piece
            .read_mem(piece_core::update::SYSTEM_TOP, &mut current)
            .map_err(|e| e.to_string())?;
        Ok(piece_core::update::changed_span(&current, data).map(|r| {
            piece_core::update::SYSTEM_TOP + r.start as u32..piece_core::update::SYSTEM_TOP + r.end as u32
        }))
    });
    let pffs = check(
        piece,
        ImageParts {
            system: false,
            pffs: true,
        },
    )
    .and_then(|()| {
        let data = piece_usb::image_pffs_area(&pfi);
        let mut current = vec![0u8; data.len()];
        piece
            .read_mem(si.pffs_top, &mut current)
            .map_err(|e| e.to_string())?;
        let differ = data
            .chunks(SECTOR_SIZE)
            .zip(current.chunks(SECTOR_SIZE))
            .filter(|(a, b)| a != b)
            .count();
        Ok((differ, data.len() / SECTOR_SIZE))
    });
    Ok(ImagePlan {
        image_info,
        device_info,
        system,
        pffs,
    })
}

/// Progress of [`write_image`].
pub enum WriteProgress {
    /// A line for the log.
    Log(String),
    /// What is going on now, with the fraction done when known.
    Status(String, Option<f32>),
}

/// Write `parts` of a PFI image to the connected device: first the PFFS (with the kernel's flash commands),
/// then the system area with `ku`, waiting until ku has written it and the device is back. The parts in
/// `force` are written whole, even where they are already the same as the device.
pub fn write_image(
    slot: &mut Option<Source>,
    image: &Path,
    parts: ImageParts,
    force: ImageParts,
    ku: Option<&Path>,
    mut progress: impl FnMut(WriteProgress),
) -> Result<Report> {
    use WriteProgress::{Log, Status};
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
        progress(Log(if force.pffs {
            "Writing the PFFS with the kernel's flash commands: every sector is erased and written (forced)"
                .into()
        } else {
            "Writing the PFFS with the kernel's flash commands".into()
        }));
        wear = dev.piece_mut().write_pffs_area(
            piece_usb::image_pffs_area(&pfi),
            force.pffs,
            |done, total| {
                progress(Status(
                    format!("Writing the PFFS… {} / {} KiB", done / 1024, total / 1024),
                    Some(done as f32 / total as f32),
                ))
            },
        )?;
        progress(Log(format!(
            "PFFS written: sectors {} erased, {} programmed without erase, {} unchanged",
            wear.erased, wear.programmed_only, wear.unchanged
        )));
        done.push("PFFS");
    }
    if let Some(ku) = ku {
        let system = piece_usb::image_system_area(&pfi);
        progress(Log(if force.system {
            "Sending the whole system area to ku (forced)".into()
        } else {
            "Comparing the system area with the device".into()
        }));
        match dev.piece_mut().start_system_update(system, &ku, force.system)? {
            None => {
                progress(Log("System area: same as the image, nothing written".into()));
                done.push("system area (unchanged)");
            }
            Some(u) => {
                progress(Log(format!(
                    "ku is running: it rewrites 0x{:06x}-0x{:06x} ({} sectors, {} byte image)",
                    u.addr.start,
                    u.addr.end - 1,
                    (u.addr.end - u.addr.start) as usize / SECTOR_SIZE,
                    u.image_len
                )));
                progress(Log(
                    "Press A on the P/ECE (or wait 10 seconds). Do not disconnect or reset it while it writes."
                        .into(),
                ));
                if u.resets {
                    progress(Log("The P/ECE restarts when the kernel has been written.".into()));
                }
                let off = (u.addr.start - piece_core::update::SYSTEM_TOP) as usize;
                let expected = &system[off..off + (u.addr.end - u.addr.start) as usize];
                let Some(Source::Device(dev)) = slot.take() else {
                    unreachable!()
                };
                let piece = dev.take();
                let location = piece.location().to_string();
                let secs_total = UPDATE_TIMEOUT.as_secs();
                let result =
                    piece_usb::finish_system_update(piece, &u, expected, UPDATE_TIMEOUT, |e| match e {
                        piece_usb::UpdateEvent::Waiting { secs } => progress(Status(
                            if secs <= 10 {
                                format!("ku is running: press A on the P/ECE (or wait 10 s) — {secs} s")
                            } else {
                                format!("Waiting for ku to write the flash and restart the P/ECE… {secs} s")
                            },
                            Some(secs as f32 / secs_total as f32),
                        )),
                        e => progress(Log(e.to_string())),
                    });
                OPEN_DEVICES.lock().unwrap().remove(&location);
                let piece = result?;
                progress(Log(format!(
                    "System area written and verified (BIOS v{})",
                    SystemInfo::version_string(piece.bios_version())
                )));
                *slot = Some(Source::Device(OpenDevice::new(piece)));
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

/// Write one PC file under the given PFFS name, replacing a file with that name. A file set is written as
/// it is, not expanded.
pub fn write_file_as(src: &mut Source, path: &Path, name: &str) -> Result<Report> {
    validate_name(name).with_context(|| format!("{name}: not a valid PFFS name"))?;
    let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let wear = {
        let mut pffs = Pffs::open(src.flash())?;
        pffs.check_fit([(name, data.len())])?;
        pffs.write_file(name, &data)?;
        pffs.wear_stats()
    };
    src.save()?;
    let host = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(Report {
        message: format!("Wrote {host} as {name}"),
        wear,
    })
}

/// Rename a PFFS file.
pub fn rename(src: &mut Source, old: &str, new: &str) -> Result<Report> {
    let wear = {
        let mut pffs = Pffs::open(src.flash())?;
        pffs.rename_file(old, new)?;
        pffs.wear_stats()
    };
    src.save()?;
    Ok(Report {
        message: format!("Renamed {old} to {new}"),
        wear,
    })
}

/// Check the consistency of the PFFS. Nothing is written.
pub fn check(src: &mut Source) -> Result<Vec<piece_core::Problem>> {
    Ok(Pffs::open(src.flash())?.check())
}

/// Defragment the PFFS of a PFI image. A device is refused: see [`piece_core::defragment`].
pub fn defrag(src: &mut Source) -> Result<Report> {
    let Source::Image { pfi, .. } = src else {
        bail!("{DEFRAG_ON_DEVICE}. {DEFRAG_ON_DEVICE_DETAIL}");
    };
    let r = piece_core::defragment(pfi)?;
    src.save()?;
    let message = if r.files_moved == 0 {
        format!("Already defragmented ({} sectors free)", r.free_sectors)
    } else {
        format!(
            "Defragmented: {} files moved, {} of them were not in consecutive sectors ({} sectors free)",
            r.files_moved, r.files_fragmented, r.free_sectors
        )
    };
    Ok(Report {
        message,
        wear: WearStats::default(),
    })
}

/// Why a device is not defragmented, and what to do instead.
pub const DEFRAG_ON_DEVICE: &str = "Only a PFI image can be defragmented";
pub const DEFRAG_ON_DEVICE_DETAIL: &str = "Defragmenting may rewrite most of the PFFS, which wears the flash of the \
     P/ECE, and an interruption would damage the PFFS.\n\nTo defragment the files on the P/ECE, save its flash with \
     Device > Save Flash as PFI Image…, open the image and choose PFFS > Defragment, then write it back with \
     Device > Write PFI Image to the P/ECE…, choosing only the PFFS. Only the sectors that differ are written.";

/// Format the PFFS: every file is lost.
pub fn format(src: &mut Source) -> Result<Report> {
    if src.flash().sysinfo().is_emergency_kernel() {
        bail!("the device is running the emergency kernel; the PFFS cannot be written");
    }
    let (free, wear) = {
        let pffs = Pffs::format(src.flash())?;
        (pffs.free_sectors(), pffs.wear_stats())
    };
    src.save()?;
    Ok(Report {
        message: format!("Formatted the PFFS ({free} sectors free)"),
        wear,
    })
}

/// The connected device, or an error when a PFI image (or nothing) is open.
fn device(slot: &mut Option<Source>) -> Result<&mut Piece> {
    match slot.as_mut() {
        Some(Source::Device(d)) => Ok(d.piece_mut()),
        _ => bail!("connect a P/ECE first"),
    }
}

/// Read the whole flash of the device into a new PFI image (`pfiedit rip`).
pub fn rip(slot: &mut Option<Source>, out: &Path, mut progress: impl FnMut(usize, usize)) -> Result<Report> {
    let piece = device(slot)?;
    let si = *piece.sysinfo();
    si.validate()
        .context("cannot determine the flash size from the SYSTEMINFO of this device")?;
    let data = piece.read_flash(&mut progress)?;
    let mut pfi = PfiImage::from_flash_contents(si, data)?;
    pfi.save(out)
        .with_context(|| format!("cannot save {}", out.display()))?;
    Ok(Report {
        message: format!(
            "Saved the flash ({} KiB) as {}",
            si.flash_size() / 1024,
            out.display()
        ),
        wear: WearStats::default(),
    })
}

/// Transfer a program (.srf or ELF) to the device and start it unless `run` is false (`pfiedit run`).
pub fn run_program(slot: &mut Option<Source>, path: &Path, run: bool) -> Result<Report> {
    let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let prog = Program::parse(&data).with_context(|| format!("cannot load {}", path.display()))?;
    device(slot)?.load_program(&prog, run)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(Report {
        message: format!(
            "Transferred {name} ({}, {} bytes){}",
            prog.format,
            prog.len(),
            if run { " and started it" } else { "" }
        ),
        wear: WearStats::default(),
    })
}

/// Whether a PC file looks like a program that [`run_program`] can transfer.
pub fn is_program(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("srf") || e.eq_ignore_ascii_case("elf"))
}

/// Capture the screen of the device: the level (0-3, 0 is white) of each dot.
pub fn capture(slot: &mut Option<Source>) -> Result<Vec<u8>> {
    Ok(device(slot)?.capture_lcd()?)
}

/// Encode a screen capture as a grayscale PNG, each dot enlarged to `scale` x `scale` pixels.
pub fn lcd_png(levels: &[u8], scale: usize) -> Result<Vec<u8>> {
    let (w, h) = (piece_usb::LCD_WIDTH, piece_usb::LCD_HEIGHT);
    let gray: Vec<u8> = (0..w * scale * h * scale)
        .map(|i| {
            let (x, y) = (i % (w * scale) / scale, i / (w * scale) / scale);
            255 - (levels[y * w + x] & 3) * 85
        })
        .collect();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, (w * scale) as u32, (h * scale) as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(&gray)?;
    writer.finish()?;
    Ok(out)
}

/// Create a PFI image from `all.bin` (`pfiedit mkpfi`). An image without a PFFS gets an empty one, so that
/// files can be put into it right away.
pub fn make_pfi(all_bin: &Path, size: piece_core::FlashSize, out: &Path) -> Result<String> {
    let bin = std::fs::read(all_bin).with_context(|| format!("cannot read {}", all_bin.display()))?;
    let mut pfi = PfiImage::from_all_bin(&bin, size)?;
    let pffs = match Pffs::open(&mut pfi) {
        Ok(p) => format!("{} files from all.bin", p.files().len()),
        Err(piece_core::Error::NotFormatted) => {
            let p = Pffs::format(&mut pfi)?;
            format!("an empty PFFS, {} sectors free", p.free_sectors())
        }
        Err(e) => return Err(e.into()),
    };
    pfi.save(out)
        .with_context(|| format!("cannot save {}", out.display()))?;
    Ok(format!("Created {} ({pffs})", out.display()))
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
    /// Title of a .pex.
    pub title: Option<String>,
    /// Icon of a .pex as a BMP.
    pub icon_bmp: Option<Arc<Vec<u8>>>,
}

/// The home folder and the special folders under it (Desktop, Downloads and so on) that exist, for the
/// PC pane to move to. Each comes with its label in the menu; the path it leads to is the real one, which
/// differs from the label where the system translates the name (on Linux `~/ダウンロード`, say).
pub fn special_folders() -> Vec<(&'static str, PathBuf)> {
    let home = dirs::home_dir();
    let mut out: Vec<(&'static str, PathBuf)> = Vec::new();
    for (label, dir) in [
        ("Home", home.clone()),
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
    ] {
        let Some(dir) = dir.filter(|d| d.is_dir()) else {
            continue;
        };
        // XDG marks a folder it does not use with the home itself: leave such a folder out.
        if (label != "Home" && home.as_ref() == Some(&dir)) || out.iter().any(|(_, d)| *d == dir) {
            continue;
        }
        out.push((label, dir));
    }
    out
}

/// The drives and the mounted volumes, removable media among them, for the PC pane to move to, each with its
/// label in the menu. Read again each time, so that what is plugged in since is there.
///
/// - Windows: the roots of the drives (`C:\\` and so on). This is also the way to another drive: a drive
///   root has no parent to go up to.
/// - macOS: the volumes under `/Volumes`, but the startup disk, which is `/` itself.
/// - Linux and the other Unixes: the media that udisks mounts for the user, under `/run/media/$USER` or
///   `/media/$USER`.
pub fn volumes() -> Vec<(String, PathBuf)> {
    #[cfg(windows)]
    {
        // SAFETY: GetLogicalDrives takes no arguments and only returns a bit mask.
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| {
                let root = format!("{}:\\", char::from(b'A' + i));
                (root.clone(), PathBuf::from(root))
            })
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        let root = std::fs::canonicalize("/").ok();
        let mut out = folders_in(Path::new("/Volumes"));
        out.retain(|(_, p)| std::fs::canonicalize(p).ok() != root);
        out
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let user = std::env::var_os("USER")
            .or_else(|| std::env::var_os("LOGNAME"))
            .or_else(|| dirs::home_dir().and_then(|h| h.file_name().map(Into::into)));
        let Some(user) = user else {
            return Vec::new();
        };
        let mut out = folders_in(&Path::new("/run/media").join(&user));
        out.extend(folders_in(&Path::new("/media").join(&user)));
        out
    }
}

/// The folders in `dir`, by name, with their names as labels. Nothing when `dir` cannot be read.
#[cfg(unix)]
fn folders_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .map(|p| {
            (
                p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                p,
            )
        })
        .collect();
    out.sort_by_key(|(label, _)| label.to_lowercase());
    out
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
        let path = e.path();
        // Only the first sector of a .pex is read, for its title and icon.
        let (title, icon_bmp) = if meta.is_file() && name.to_lowercase().ends_with(".pex") {
            read_head(&path)
                .map(|head| pex_title_and_icon(&head))
                .unwrap_or_default()
        } else {
            (None, None)
        };
        out.push(PcEntry {
            name,
            path,
            is_dir: meta.is_dir(),
            size: meta.len(),
            title,
            icon_bmp,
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
    fn lcd_png_is_enlarged_grayscale() {
        let mut levels = vec![0u8; piece_usb::LCD_WIDTH * piece_usb::LCD_HEIGHT];
        levels[0] = 3; // black dot at the top left
        let png = lcd_png(&levels, 2).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (256, 176));
        assert_eq!(info.color_type, png::ColorType::Grayscale);
        assert_eq!(&buf[..3], &[0, 0, 255]);
        assert_eq!(buf[256], 0, "the dot is 2 pixels high");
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
