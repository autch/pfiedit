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
use rust_i18n::t;

use crate::app::{Unit, count};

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
        let pfi = PfiImage::load(path).with_context(|| t!("err.cannot_open", path = path.display()))?;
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
                .with_context(|| t!("err.cannot_save", path = path.display()))?;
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

impl Snapshot {
    /// Short description for the window title and the pane header, in the current language.
    pub fn description(&self) -> String {
        match (&self.path, &self.location) {
            (Some(path), _) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            (None, Some(location)) if self.sysinfo.is_emergency_kernel() => {
                t!("snapshot.device_emergency", location = location).into()
            }
            (None, Some(location)) => t!("snapshot.device", location = location).into(),
            (None, None) => String::new(),
        }
    }
}

/// Read the listing, including .pex titles and icons.
pub fn snapshot(src: &mut Source) -> Snapshot {
    let is_device = src.is_device();
    let location = src.location();
    let path = match src {
        Source::Image { path, .. } => Some(path.clone()),
        Source::Device(_) => None,
    };
    let sysinfo = *src.flash().sysinfo();
    let mut snap = Snapshot {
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
        snap.pffs_error = Some(t!("snapshot.emergency").into());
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
    t!(
        "report.wear",
        erased = w.erased,
        programmed = w.programmed_only,
        unchanged = w.unchanged
    )
    .into()
}

impl Report {
    pub fn status_line(&self, is_device: bool) -> String {
        // Nothing was written at all (every file was already the same): no sector counts to show.
        if is_device && self.wear != WearStats::default() {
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
            let fixed = suggest_name(&host).with_context(|| t!("err.no_valid_name", host = host))?;
            renamed.push(format!("{host} → {fixed}"));
            fixed
        };
        let data = std::fs::read(path).with_context(|| t!("err.cannot_read", path = path.display()))?;
        jobs.push((name, data));
    }
    if jobs.is_empty() {
        bail!("{}", t!("err.no_files"));
    }
    let (written, wear) = {
        let mut pffs = Pffs::open(src.flash())?;
        // Fail before writing anything if the files need more sectors or directory entries than are free.
        pffs.check_fit(jobs.iter().map(|(n, d)| (n.as_str(), d.len())))?;
        let written = pffs.batch(|b| {
            let mut written = 0;
            for (name, data) in &jobs {
                written += usize::from(b.write_file(name, data)?);
            }
            Ok(written)
        })?;
        (written, pffs.wear_stats())
    };
    src.save()?;
    let unchanged = jobs.len() - written;
    let from: Vec<&str> = pc.folders.iter().chain(&pc.sets).map(String::as_str).collect();
    let mut message: String = if written == 0 {
        t!("report.all_unchanged", files = count(unchanged, Unit::File)).into()
    } else {
        let files = count(written, Unit::File);
        let mut m: String = if from.is_empty() {
            t!("report.wrote", files = files).into()
        } else {
            t!("report.wrote_from", files = files, from = from.join(", ")).into()
        };
        if unchanged > 0 {
            m.push_str(&t!("report.also_unchanged", files = count(unchanged, Unit::File)));
        }
        m
    };
    if !renamed.is_empty() {
        message.push_str(&t!("report.renamed", list = renamed.join(", ")));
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
    let pfi = PfiImage::load(image).with_context(|| t!("err.cannot_open", path = image.display()))?;
    let Some(Source::Device(dev)) = slot.as_mut() else {
        bail!("{}", t!("err.connect_first"));
    };
    let si = *pfi.sysinfo();
    let files: String = Pffs::open(PfiImage::from_bytes(&pfi.to_bytes())?)
        .map(|p| count(p.files().len(), Unit::File))
        .unwrap_or_else(|_| t!("plan.no_pffs").into());
    let (y, m, d) = si.bios_date_ymd();
    let image_info = t!(
        "plan.image_info",
        bios = SystemInfo::version_string(si.bios_ver),
        date = format!("{y:04}.{m:02}.{d:02}"),
        kib = si.flash_size() / 1024,
        files = files
    )
    .into();
    let piece = dev.piece_mut();
    let device_info = if piece.is_emergency_kernel() {
        t!(
            "plan.device_info_emergency",
            location = piece.location(),
            bios = SystemInfo::version_string(piece.bios_version())
        )
    } else {
        t!(
            "plan.device_info",
            location = piece.location(),
            bios = SystemInfo::version_string(piece.bios_version())
        )
    }
    .into();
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
    let pfi = PfiImage::load(image).with_context(|| t!("err.cannot_open", path = image.display()))?;
    let ku = match (parts.system, ku) {
        (false, _) => None,
        (true, None) => Some(piece_usb::bundled_ku()),
        (true, Some(p)) => {
            let data = std::fs::read(p).with_context(|| t!("err.cannot_read", path = p.display()))?;
            Some(Program::parse(&data).with_context(|| t!("err.cannot_load", path = p.display()))?)
        }
    };
    let Some(Source::Device(dev)) = slot.as_mut() else {
        bail!("{}", t!("err.connect_first"));
    };
    piece_usb::check_image_write(dev.piece(), &pfi, parts)?;

    let mut done: Vec<String> = Vec::new();
    let mut wear = WearStats::default();
    if parts.pffs {
        progress(Log(if force.pffs {
            t!("log.pffs_forced").into()
        } else {
            t!("log.pffs").into()
        }));
        wear = dev.piece_mut().write_pffs_area(
            piece_usb::image_pffs_area(&pfi),
            force.pffs,
            |done, total| {
                progress(Status(
                    t!("log.pffs_progress", done = done / 1024, total = total / 1024).into(),
                    Some(done as f32 / total as f32),
                ))
            },
        )?;
        progress(Log(t!(
            "log.pffs_done",
            erased = wear.erased,
            programmed = wear.programmed_only,
            unchanged = wear.unchanged
        )
        .into()));
        done.push(t!("report.part_pffs").into());
    }
    if let Some(ku) = ku {
        let system = piece_usb::image_system_area(&pfi);
        progress(Log(if force.system {
            t!("log.system_forced").into()
        } else {
            t!("log.system_compare").into()
        }));
        match dev.piece_mut().start_system_update(system, &ku, force.system)? {
            None => {
                progress(Log(t!("log.system_same").into()));
                done.push(t!("report.part_system_same").into());
            }
            Some(u) => {
                progress(Log(t!(
                    "log.ku_running",
                    start = format!("0x{:06x}", u.addr.start),
                    end = format!("0x{:06x}", u.addr.end - 1),
                    sectors = (u.addr.end - u.addr.start) as usize / SECTOR_SIZE,
                    bytes = u.image_len
                )
                .into()));
                progress(Log(t!("log.press_a").into()));
                if u.resets {
                    progress(Log(t!("log.restarts").into()));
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
                                t!("log.wait_a", secs = secs).into()
                            } else {
                                t!("log.wait_ku", secs = secs).into()
                            },
                            Some(secs as f32 / secs_total as f32),
                        )),
                        e => progress(Log(e.to_string())),
                    });
                OPEN_DEVICES.lock().unwrap().remove(&location);
                let piece = result?;
                progress(Log(t!(
                    "log.system_done",
                    bios = SystemInfo::version_string(piece.bios_version())
                )
                .into()));
                *slot = Some(Source::Device(OpenDevice::new(piece)));
                done.push(t!("report.part_system").into());
            }
        }
    }
    Ok(Report {
        message: t!(
            "report.wrote_image",
            parts = done.join(&t!("report.and")),
            image = image.file_name().unwrap_or_default().to_string_lossy()
        )
        .into(),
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
        std::fs::write(&dest, data).with_context(|| t!("err.cannot_write", path = dest.display()))?;
    }
    Ok(Report {
        message: t!(
            "report.copied",
            files = count(names.len(), Unit::File),
            dir = dir.display()
        )
        .into(),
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
        message: t!("report.deleted", files = count(names.len(), Unit::File)).into(),
        wear,
    })
}

/// Write one PC file under the given PFFS name, replacing a file with that name. A file set is written as
/// it is, not expanded.
pub fn write_file_as(src: &mut Source, path: &Path, name: &str) -> Result<Report> {
    validate_name(name).with_context(|| t!("err.bad_name", name = name))?;
    let data = std::fs::read(path).with_context(|| t!("err.cannot_read", path = path.display()))?;
    let (written, wear) = {
        let mut pffs = Pffs::open(src.flash())?;
        pffs.check_fit([(name, data.len())])?;
        let written = pffs.write_file(name, &data)?;
        (written, pffs.wear_stats())
    };
    src.save()?;
    let host = path.file_name().unwrap_or_default().to_string_lossy();
    let key = if written {
        "report.wrote_as"
    } else {
        "report.wrote_as_unchanged"
    };
    Ok(Report {
        message: t!(key, host = host, name = name).into(),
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
        message: t!("report.renamed_file", old = old, new = new).into(),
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
        bail!("{}", t!("defrag.device_title"));
    };
    let r = piece_core::defragment(pfi)?;
    src.save()?;
    let message = if r.files_moved == 0 {
        t!("report.defrag_nothing", free = r.free_sectors).into()
    } else {
        t!(
            "report.defrag",
            moved = r.files_moved,
            fragmented = r.files_fragmented,
            free = r.free_sectors
        )
        .into()
    };
    Ok(Report {
        message,
        wear: WearStats::default(),
    })
}

/// Format the PFFS: every file is lost.
pub fn format(src: &mut Source) -> Result<Report> {
    if src.flash().sysinfo().is_emergency_kernel() {
        bail!("{}", t!("err.emergency"));
    }
    let (free, wear) = {
        let pffs = Pffs::format(src.flash())?;
        (pffs.free_sectors(), pffs.wear_stats())
    };
    src.save()?;
    Ok(Report {
        message: t!("report.formatted", free = free).into(),
        wear,
    })
}

/// The connected device, or an error when a PFI image (or nothing) is open.
fn device(slot: &mut Option<Source>) -> Result<&mut Piece> {
    match slot.as_mut() {
        Some(Source::Device(d)) => Ok(d.piece_mut()),
        _ => bail!("{}", t!("err.connect_first")),
    }
}

/// Read the whole flash of the device into a new PFI image (`pfiedit rip`).
pub fn rip(slot: &mut Option<Source>, out: &Path, mut progress: impl FnMut(usize, usize)) -> Result<Report> {
    let piece = device(slot)?;
    let si = *piece.sysinfo();
    si.validate().context(t!("err.no_flash_size"))?;
    let data = piece.read_flash(&mut progress)?;
    let mut pfi = PfiImage::from_flash_contents(si, data)?;
    pfi.save(out)
        .with_context(|| t!("err.cannot_save", path = out.display()))?;
    Ok(Report {
        message: t!(
            "report.ripped",
            kib = si.flash_size() / 1024,
            path = out.display()
        )
        .into(),
        wear: WearStats::default(),
    })
}

/// Transfer a program (.srf or ELF) to the device and start it unless `run` is false (`pfiedit run`).
pub fn run_program(slot: &mut Option<Source>, path: &Path, run: bool) -> Result<Report> {
    let data = std::fs::read(path).with_context(|| t!("err.cannot_read", path = path.display()))?;
    let prog = Program::parse(&data).with_context(|| t!("err.cannot_load", path = path.display()))?;
    device(slot)?.load_program(&prog, run)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (format, bytes) = (prog.format.to_string(), prog.len());
    Ok(Report {
        message: if run {
            t!(
                "report.transferred_run",
                name = name,
                format = format,
                bytes = bytes
            )
        } else {
            t!("report.transferred", name = name, format = format, bytes = bytes)
        }
        .into(),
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
    let bin = std::fs::read(all_bin).with_context(|| t!("err.cannot_read", path = all_bin.display()))?;
    let mut pfi = PfiImage::from_all_bin(&bin, size)?;
    let pffs = match Pffs::open(&mut pfi) {
        Ok(p) => t!(
            "report.pffs_from_all_bin",
            files = count(p.files().len(), Unit::File)
        ),
        Err(piece_core::Error::NotFormatted) => {
            let p = Pffs::format(&mut pfi)?;
            t!("report.pffs_empty", free = p.free_sectors())
        }
        Err(e) => return Err(e.into()),
    };
    pfi.save(out)
        .with_context(|| t!("err.cannot_save", path = out.display()))?;
    Ok(t!("report.created", path = out.display(), pffs = pffs).into())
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
pub fn special_folders() -> Vec<(String, PathBuf)> {
    let home = dirs::home_dir();
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for (is_home, label, dir) in [
        (true, t!("places.home"), home.clone()),
        (false, t!("places.desktop"), dirs::desktop_dir()),
        (false, t!("places.documents"), dirs::document_dir()),
        (false, t!("places.downloads"), dirs::download_dir()),
        (false, t!("places.pictures"), dirs::picture_dir()),
    ] {
        let Some(dir) = dir.filter(|d| d.is_dir()) else {
            continue;
        };
        // XDG marks a folder it does not use with the home itself: leave such a folder out.
        if (!is_home && home.as_ref() == Some(&dir)) || out.iter().any(|(_, d)| *d == dir) {
            continue;
        }
        out.push((label.into(), dir));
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
    for e in std::fs::read_dir(dir).with_context(|| t!("err.cannot_read", path = dir.display()))? {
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
    fn write_report_counts_files_already_the_same() {
        let root = std::env::temp_dir().join(format!("pfiedit-backend-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        std::fs::write(&a, b"aaa").unwrap();
        std::fs::write(&b, b"bbb").unwrap();
        let mut all = vec![0u8; 64];
        all[8..28].copy_from_slice(b"Piece Kernel Program");
        let pfi = PfiImage::from_all_bin(&all, piece_core::FlashSize::K512).unwrap();
        let image = root.join("test.pfi");
        Pffs::format(pfi).unwrap().into_inner().save(&image).unwrap();
        let mut src = Source::open_image(&image).unwrap();
        let both = PcFiles {
            files: vec![a.clone(), b.clone()],
            sets: Vec::new(),
            folders: Vec::new(),
        };

        assert_eq!(write_files(&mut src, &both).unwrap().message, "Wrote 2 files");
        std::fs::write(&b, b"BBB").unwrap();
        assert_eq!(
            write_files(&mut src, &both).unwrap().message,
            "Wrote 1 file (1 file already the same, skipped)"
        );
        let r = write_files(&mut src, &both).unwrap();
        assert_eq!(r.message, "2 files already the same, nothing written");
        assert_eq!(r.status_line(true), r.message);
        assert_eq!(
            write_file_as(&mut src, &a, "a.txt").unwrap().message,
            "a.txt is already the same as a.txt, nothing written"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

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
