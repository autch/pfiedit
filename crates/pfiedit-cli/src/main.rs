//! Command-line front end of pfiedit. Operates on a PFI image (`--image`) or a P/ECE connected via USB.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use piece_core::fileset;
use piece_core::pex::PexInfo;
use piece_core::program::Program;
use piece_core::{
    Flash, FlashSize, MAX_DIR, Pffs, PfiImage, SECTOR_SIZE, SystemInfo, sector_count, suggest_name,
    validate_name,
};
use piece_usb::Piece;

/// `pfiedit --version`: the version, then the copyright and the licenses.
const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nCopyright (c) 2026 Autch\n",
    "\n",
    "pfiedit is under the MIT License (see LICENSE), except for the parts derived from the P/ECE\n",
    "SDK (Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc.), which are redistributed\n",
    "under the terms of AQUAPLUS; LICENSE-PIECE-SDK.md lists those files and quotes the terms.\n",
    "\n",
    "AQUAPLUS Co., Ltd. is not responsible for any problem this software causes to your P/ECE or PC.\n",
    "Do not contact AQUAPLUS about this software.",
);

#[derive(Parser)]
#[command(
    name = "pfiedit",
    version,
    long_version = LONG_VERSION,
    about = "Manage the P/ECE flash file system (PFFS) on a real device or in a PFI image",
    after_help = "Copyright (c) 2026 Autch. MIT License, with parts derived from the P/ECE SDK; see `pfiedit --version`."
)]
struct Cli {
    /// PFI image to operate on. Without this option, the P/ECE connected via USB is used
    #[arg(short, long, global = true, value_name = "PFI")]
    image: Option<PathBuf>,

    /// P/ECE to use when several are connected: its number or USB location from `pfiedit devices`
    #[arg(
        short,
        long,
        global = true,
        value_name = "N|LOCATION",
        conflicts_with = "image"
    )]
    device: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show SYSTEMINFO and PFFS usage
    Info,
    /// List files
    Ls,
    /// Write files from the PC (existing files with the same name are replaced)
    ///
    /// A file set (`.pfs`, a text file listing one file per line, as used by WinISD) writes the files it
    /// lists. `@LIST` does the same for a list file with any extension. Entries are relative to the
    /// directory of the list.
    Put {
        #[arg(required = true, value_name = "FILE|SET.pfs|@LIST")]
        files: Vec<PathBuf>,
        /// Name on the PFFS (only when a single file is given; the file is written as it is, even a .pfs)
        #[arg(long = "as", value_name = "NAME")]
        name: Option<String>,
        /// Fix names not allowed on the PFFS (lowercase them, replace invalid characters with '_')
        #[arg(long)]
        fix_names: bool,
        /// Write even files that are already the same: every sector of these files is erased and written
        /// again, e.g. to repair a file that was written wrongly (this wears the flash; normally a file
        /// with the same contents is skipped and only the sectors that differ are written)
        #[arg(long)]
        force: bool,
    },
    /// Copy files to the PC
    Get {
        #[arg(required = true)]
        names: Vec<String>,
        /// Destination directory
        #[arg(short, long, default_value = ".")]
        output: PathBuf,
    },
    /// Delete files
    Rm {
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Rename a file
    Mv { old: String, new: String },
    /// Check the consistency of the PFFS
    Check,
    /// Put every file of a PFI image in consecutive sectors and pack the files (images only; for a P/ECE,
    /// defragment an image saved with `rip` and write it back with `write-pfi --pffs-only`)
    Defrag,
    /// Format the PFFS (ALL FILES ARE LOST)
    Format {
        /// Required to confirm
        #[arg(long)]
        yes: bool,
    },
    /// Create a new PFI image from all.bin
    Mkpfi {
        all_bin: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = Size::K512)]
        size: Size,
        /// Format the PFFS after creation (if all.bin does not contain one)
        #[arg(long)]
        format: bool,
    },
    /// Dump the whole flash of the device into a PFI image
    Rip { output: PathBuf },
    /// Write a PFI image to the device, like WinPKu. By default only the system area (kernel and fonts) is
    /// written; the emergency kernel in the first two sectors is never written
    WritePfi {
        #[arg(value_name = "IMAGE")]
        pfi: PathBuf,
        /// Also write the PFFS: EVERY FILE ON THE DEVICE IS REPLACED by the files of the image
        #[arg(long)]
        pffs: bool,
        /// Write only the PFFS, not the system area
        #[arg(long, conflicts_with = "pffs")]
        pffs_only: bool,
        /// Write even what is already the same as the image: every sector of the chosen parts is erased and
        /// written again (this wears the flash; normally only the sectors that differ are written)
        #[arg(long)]
        force: bool,
        /// Use this updater (`ku.srf` or ELF) instead of the bundled ku (a rebuild of sysdev/ku of the SDK)
        #[arg(long, env = "PFIEDIT_KU", value_name = "KU")]
        ku: Option<PathBuf>,
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// List connected P/ECE devices
    Devices,
    /// Transfer a program (.srf or ELF) to the device and run it
    Run {
        program: PathBuf,
        /// Only transfer, do not run
        #[arg(long)]
        no_run: bool,
    },
    /// Capture the device's screen into a PGM image
    Capture { output: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum Size {
    #[value(name = "512k")]
    K512,
    #[value(name = "2m")]
    M2,
}

/// What we operate on: a PFI file or a real device.
enum Target {
    Image { path: PathBuf, pfi: PfiImage },
    Usb(Piece),
}

impl Target {
    fn open(image: Option<&Path>, device: Option<&str>) -> Result<Self> {
        match image {
            Some(path) => {
                let pfi = PfiImage::load(path).with_context(|| format!("cannot open {}", path.display()))?;
                Ok(Target::Image {
                    path: path.to_path_buf(),
                    pfi,
                })
            }
            None => {
                let piece = Piece::open_selected(device)?;
                if piece.is_emergency_kernel() {
                    eprintln!("note: the device is running the emergency kernel; the PFFS is not available");
                }
                Ok(Target::Usb(piece))
            }
        }
    }

    fn flash(&mut self) -> &mut dyn Flash {
        match self {
            Target::Image { pfi, .. } => pfi,
            Target::Usb(p) => p,
        }
    }

    fn pffs(&mut self) -> Result<Pffs<&mut dyn Flash>> {
        Ok(Pffs::open(self.flash())?)
    }

    /// Save a modified PFI image (changes on a real device are already applied).
    fn finish(self) -> Result<()> {
        if let Target::Image { path, mut pfi } = self
            && pfi.is_modified()
        {
            pfi.save(&path)
                .with_context(|| format!("cannot save {}", path.display()))?;
        }
        Ok(())
    }

    fn usb(&mut self) -> Result<&mut Piece> {
        match self {
            Target::Usb(p) => Ok(p),
            Target::Image { .. } => bail!("this command needs a real device (remove --image)"),
        }
    }
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Mkpfi {
            all_bin,
            output,
            size,
            format,
        } => return mkpfi(&all_bin, &output, size, format),
        Command::Devices => return devices(),
        Command::WritePfi {
            pfi,
            pffs,
            pffs_only,
            ku,
            yes,
            force,
        } => {
            let parts = piece_usb::ImageParts {
                system: !pffs_only,
                pffs: pffs || pffs_only,
            };
            if cli.image.is_some() {
                bail!("this command needs a real device (remove --image)");
            }
            return write_pfi(cli.device.as_deref(), &pfi, parts, force, ku.as_deref(), yes);
        }
        Command::Defrag if cli.image.is_none() => bail!(
            "defrag works only on a PFI image (--image), to spare the flash of the P/ECE. Save the flash \
             with `pfiedit rip IMAGE`, run `pfiedit --image IMAGE defrag` and write the image back with \
             `pfiedit write-pfi --pffs-only IMAGE`: only the sectors that differ are written"
        ),
        Command::Run { program, no_run } => {
            return run_program(cli.image.as_deref(), cli.device.as_deref(), &program, no_run);
        }
        _ => {}
    }

    let mut target = Target::open(cli.image.as_deref(), cli.device.as_deref())?;
    match cli.command {
        Command::Info => info(&mut target)?,
        Command::Ls => ls(&mut target)?,
        Command::Put {
            files,
            name,
            fix_names,
            force,
        } => put(&mut target, &files, name, fix_names, force)?,
        Command::Get { names, output } => get(&mut target, &names, &output)?,
        Command::Rm { names } => {
            let mut pffs = target.pffs()?;
            pffs.batch(|b| {
                for n in &names {
                    b.delete_file(n)?;
                    println!("deleted: {n}");
                }
                Ok(())
            })?;
            print_wear(&pffs);
        }
        Command::Mv { old, new } => {
            let mut pffs = target.pffs()?;
            pffs.rename_file(&old, &new)?;
            println!("{old} -> {new}");
            print_wear(&pffs);
        }
        Command::Check => {
            let problems = target.pffs()?.check();
            if problems.is_empty() {
                println!("no problems found");
            }
            for p in &problems {
                println!("{p}");
            }
            if problems
                .iter()
                .any(|p| p.severity == piece_core::Severity::Notice)
            {
                println!(
                    "`pfiedit --image IMAGE defrag` puts the files of a PFI image in consecutive sectors"
                );
            }
            if problems.iter().any(|p| p.is_error()) {
                bail!("errors found");
            }
        }
        Command::Defrag => {
            let Target::Image { pfi, .. } = &mut target else {
                unreachable!("refused above");
            };
            let r = piece_core::defragment(pfi)?;
            if r.files_moved == 0 {
                println!("already defragmented ({} sectors free)", r.free_sectors);
            } else {
                println!(
                    "{} files moved, {} of them were not in consecutive sectors; {} sectors free after the files",
                    r.files_moved, r.files_fragmented, r.free_sectors
                );
            }
        }
        Command::Format { yes } => {
            if !yes {
                bail!("ALL FILES WILL BE LOST; pass --yes to proceed");
            }
            let p = Pffs::format(target.flash())?;
            println!("PFFS formatted ({} sectors free)", p.free_sectors());
            print_wear(&p);
        }
        Command::Rip { output } => rip(&mut target, &output)?,
        Command::Capture { output } => {
            let pixels = target.usb()?.capture_lcd()?;
            write_pgm(&output, &pixels)?;
            println!("saved {}", output.display());
        }
        Command::Mkpfi { .. } | Command::Devices | Command::Run { .. } | Command::WritePfi { .. } => {
            unreachable!()
        }
    }
    target.finish()
}

/// Transfer a program to the device. The file is read and checked before connecting, so that a bad file
/// is reported even when no device is attached.
fn run_program(image: Option<&Path>, device: Option<&str>, path: &Path, no_run: bool) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let prog = Program::parse(&data).with_context(|| format!("cannot load {}", path.display()))?;
    if image.is_some() {
        bail!("this command needs a real device (remove --image)");
    }
    for seg in &prog.segments {
        println!(
            "  0x{:06x}-0x{:06x} ({} bytes)",
            seg.addr,
            seg.end() - 1,
            seg.data.len()
        );
    }
    let mut target = Target::open(None, device)?;
    target.usb()?.load_program(&prog, !no_run)?;
    println!(
        "transferred {} ({}, {} bytes){}",
        path.display(),
        prog.format,
        prog.len(),
        if no_run { "" } else { " and started it" }
    );
    Ok(())
}

fn info(target: &mut Target) -> Result<()> {
    if let Target::Image { path, pfi } = target {
        println!("{} (image offset {})", path.display(), pfi.source_offset());
    }
    let si = *target.flash().sysinfo();
    println!("{si}");
    if si.is_emergency_kernel() {
        return Ok(());
    }
    match target.pffs() {
        Ok(p) => println!("{}", usage(&p)),
        Err(e) => println!("PFFS: {e}"),
    }
    Ok(())
}

fn ls(target: &mut Target) -> Result<()> {
    let mut pffs = target.pffs()?;
    let files = pffs.files();
    println!("{:>3}  {:<12} {:>8} {:>4}  Title", "#", "Name", "Size", "Sec");
    for f in &files {
        let title = if f.name.ends_with(".pex") {
            pffs.read_file_head(&f.name, SECTOR_SIZE)
                .ok()
                .and_then(|h| PexInfo::parse(&h).ok())
                .and_then(|i| i.title)
                .unwrap_or_default()
        } else {
            String::new()
        };
        let sectors = sector_count(f.size as usize);
        println!(
            "{:>3}  {:<12} {:>8} {sectors:>4}  {title}",
            f.index, f.name, f.size
        );
    }
    println!("{}", usage(&pffs));
    Ok(())
}

/// Free space in the units that limit what fits: whole 4 KiB sectors and directory entries.
fn usage<F: Flash>(p: &Pffs<F>) -> String {
    let files = p.files();
    let used: u64 = files.iter().map(|f| f.size as u64).sum();
    format!(
        "{} files ({} bytes); {} of {} sectors free ({} KiB); {} of {} directory entries free",
        files.len(),
        used,
        p.free_sectors(),
        p.capacity_sectors(),
        p.free_sectors() * SECTOR_SIZE / 1024,
        p.free_entries(),
        MAX_DIR
    )
}

fn put(
    target: &mut Target,
    files: &[PathBuf],
    name: Option<String>,
    fix_names: bool,
    force: bool,
) -> Result<()> {
    if name.is_some() && files.len() != 1 {
        bail!("--as can only be used with a single file");
    }
    let expanded;
    let files = if name.is_some() {
        files
    } else {
        expanded = expand_file_lists(files)?;
        expanded.as_slice()
    };
    // Validate names and read every file first, so that we fail before touching the flash.
    let mut jobs = Vec::new();
    for path in files {
        let host = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pffs_name = match &name {
            Some(n) => n.clone(),
            None if validate_name(&host).is_ok() => host.clone(),
            None if fix_names => suggest_name(&host)
                .with_context(|| format!("{host}: cannot turn this into a valid PFFS name"))?,
            None => {
                let hint = suggest_name(&host)
                    .map(|s| format!(" (try --as {s} or --fix-names)"))
                    .unwrap_or_default();
                bail!("{host}: not a valid PFFS file name{hint}");
            }
        };
        validate_name(&pffs_name).map_err(|e| anyhow::anyhow!("{pffs_name}: {e}"))?;
        let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        jobs.push((path, pffs_name, data));
    }

    // Write everything in one batch so that the master block is rewritten only once.
    let mut pffs = target.pffs()?;
    pffs.check_fit(jobs.iter().map(|(_, n, d)| (n.as_str(), d.len())))?;
    let written = pffs.batch(|b| {
        let mut written = 0;
        for (path, pffs_name, data) in &jobs {
            let wrote = if force {
                b.rewrite_file(pffs_name, data)?;
                true
            } else {
                b.write_file(pffs_name, data)?
            };
            if wrote {
                println!("wrote: {} -> {pffs_name} ({} bytes)", path.display(), data.len());
                written += 1;
            } else {
                println!(
                    "unchanged: {} -> {pffs_name} (same contents, nothing written)",
                    path.display()
                );
            }
        }
        Ok(written)
    })?;
    if written > 0 {
        print_wear(&pffs);
    }
    Ok(())
}

/// Replace `@LIST` arguments and `.pfs` file sets with the files they list.
fn expand_file_lists(args: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for arg in args {
        let list = match arg.to_str().and_then(|s| s.strip_prefix('@')) {
            Some(list) => PathBuf::from(list),
            None if fileset::is_file_set(arg) => arg.clone(),
            None => {
                out.push(arg.clone());
                continue;
            }
        };
        let entries = fileset::read_file_set(&list)?;
        if entries.is_empty() {
            bail!("{}: the list is empty", list.display());
        }
        println!("{}: {} file(s)", list.display(), entries.len());
        out.extend(entries);
    }
    Ok(out)
}

/// Show how many sectors were actually rewritten (a measure of flash wear on a real device).
fn print_wear<F: Flash>(pffs: &Pffs<F>) {
    let w = pffs.wear_stats();
    println!(
        "sectors: {} erased, {} programmed without erase, {} unchanged",
        w.erased, w.programmed_only, w.unchanged
    );
}

fn get(target: &mut Target, names: &[String], output: &Path) -> Result<()> {
    let mut pffs = target.pffs()?;
    std::fs::create_dir_all(output)?;
    for n in names {
        let data = pffs.read_file(n)?;
        let dest = output.join(n);
        std::fs::write(&dest, &data).with_context(|| format!("cannot write {}", dest.display()))?;
        println!("copied: {n} -> {} ({} bytes)", dest.display(), data.len());
    }
    Ok(())
}

fn mkpfi(all_bin: &Path, output: &Path, size: Size, format: bool) -> Result<()> {
    let bin = std::fs::read(all_bin).with_context(|| format!("cannot read {}", all_bin.display()))?;
    let size = match size {
        Size::K512 => FlashSize::K512,
        Size::M2 => FlashSize::M2,
    };
    let mut pfi = PfiImage::from_all_bin(&bin, size)?;
    match Pffs::open(&mut pfi) {
        Ok(p) => println!(
            "PFFS: {} files, {} sectors free",
            p.files().len(),
            p.free_sectors()
        ),
        Err(piece_core::Error::NotFormatted) if format => {
            let p = Pffs::format(&mut pfi)?;
            println!("PFFS formatted ({} sectors free)", p.free_sectors());
        }
        Err(piece_core::Error::NotFormatted) => {
            println!("note: all.bin contains no PFFS; pass --format to create an empty one");
        }
        Err(e) => return Err(e.into()),
    }
    pfi.save(output)
        .with_context(|| format!("cannot save {}", output.display()))?;
    println!("created {}", output.display());
    Ok(())
}

fn devices() -> Result<()> {
    let list = piece_usb::list_devices()?;
    if list.is_empty() {
        println!("no P/ECE connected");
    }
    for (i, d) in list.iter().enumerate() {
        // Opening the device shows which one it is; it fails while another program is using it.
        let desc = match Piece::open(d) {
            Ok(p) => {
                let si = p.sysinfo();
                if si.is_emergency_kernel() {
                    "emergency kernel".to_string()
                } else {
                    format!("BIOS v{}", SystemInfo::version_string(si.bios_ver))
                }
            }
            Err(e) => format!("cannot open: {e}"),
        };
        println!("#{i}  {:<12} {desc}", d.location());
    }
    Ok(())
}

fn rip(target: &mut Target, output: &Path) -> Result<()> {
    let piece = target.usb()?;
    let si: SystemInfo = *piece.sysinfo();
    si.validate()
        .context("cannot determine the flash size from this device's SYSTEMINFO")?;
    println!("{si}");
    let data = piece.read_flash(|done, total| {
        eprint!("\rreading {:>4} / {} KiB", done / 1024, total / 1024);
    })?;
    eprintln!();
    let mut pfi = PfiImage::from_flash_contents(si, data)?;
    pfi.save(output)
        .with_context(|| format!("cannot save {}", output.display()))?;
    println!("saved {}", output.display());
    Ok(())
}

fn write_pfi(
    device: Option<&str>,
    path: &Path,
    parts: piece_usb::ImageParts,
    force: bool,
    ku: Option<&Path>,
    yes: bool,
) -> Result<()> {
    use piece_usb::{finish_system_update, image_pffs_area, image_system_area};
    // Read everything before connecting, so that a bad file is reported before the device is touched.
    let pfi = PfiImage::load(path).with_context(|| format!("cannot open {}", path.display()))?;
    let ku = match (parts.system, ku) {
        (false, _) => None,
        (true, None) => Some(piece_usb::bundled_ku()),
        (true, Some(p)) => {
            let data = std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?;
            Some(Program::parse(&data).with_context(|| format!("cannot load {}", p.display()))?)
        }
    };
    let mut piece = Piece::open_selected(device)?;
    piece_usb::check_image_write(&piece, &pfi, parts)?;

    let si = pfi.sysinfo();
    println!(
        "device: USB {}, BIOS v{}",
        piece.location(),
        SystemInfo::version_string(piece.bios_version())
    );
    println!("image:  {}", path.display());
    if parts.system {
        println!(
            "  system area 0x{:06x}-0x{:06x} (kernel and fonts), written by ku",
            piece_core::update::SYSTEM_TOP,
            si.pffs_top - 1
        );
    }
    if parts.pffs {
        let files = Pffs::open(PfiImage::from_bytes(&pfi.to_bytes())?).map(|p| p.files().len());
        println!(
            "  PFFS 0x{:06x}-0x{:06x}: EVERY FILE ON THE DEVICE IS REPLACED{}",
            si.pffs_top,
            si.pffs_end - 1,
            match files {
                Ok(n) => format!(" ({n} files in the image)"),
                Err(_) => " (the image has no valid PFFS)".to_string(),
            }
        );
    }
    if force {
        println!("  --force: every sector of these parts is erased and written, even where it is the same");
    }
    println!("Do not disconnect or reset the device until pfiedit reports that it is done.");
    if !yes && !confirm("Write the PFI image to the device?")? {
        bail!("cancelled");
    }

    if parts.pffs {
        let wear = piece.write_pffs_area(image_pffs_area(&pfi), force, |done, total| {
            eprint!("\rwriting the PFFS {:>4} / {} KiB", done / 1024, total / 1024);
        })?;
        eprintln!();
        println!(
            "PFFS written: sectors {} erased, {} programmed without erase, {} unchanged",
            wear.erased, wear.programmed_only, wear.unchanged
        );
    }
    if let Some(ku) = ku {
        let system = image_system_area(&pfi);
        match piece.start_system_update(system, &ku, force)? {
            None => println!("system area: same as the image, nothing written"),
            Some(u) => {
                println!(
                    "ku is running: it rewrites 0x{:06x}-0x{:06x} ({} sectors, {} byte image)",
                    u.addr.start,
                    u.addr.end - 1,
                    sector_count((u.addr.end - u.addr.start) as usize),
                    u.image_len
                );
                println!(
                    "Press A on the P/ECE (or wait 10 seconds). Do not disconnect or reset it while it writes."
                );
                if u.resets {
                    println!("The P/ECE restarts when the kernel has been written.");
                }
                let off = (u.addr.start - piece_core::update::SYSTEM_TOP) as usize;
                let expected = &system[off..off + (u.addr.end - u.addr.start) as usize];
                let timeout = std::time::Duration::from_secs(180);
                let piece = finish_system_update(piece, &u, expected, timeout, |e| match e {
                    piece_usb::UpdateEvent::Waiting { .. } => eprint!("\r{e}   "),
                    e => eprintln!("\n{e}"),
                })?;
                eprintln!();
                println!(
                    "system area written and verified (BIOS v{})",
                    SystemInfo::version_string(piece.bios_version())
                );
            }
        }
    }
    Ok(())
}

fn confirm(question: &str) -> Result<bool> {
    use std::io::Write as _;
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y" | "yes"))
}

/// Write pixels with levels 0-3 (0 is white) as an 8-bit grayscale PGM.
fn write_pgm(path: &Path, pixels: &[u8]) -> Result<()> {
    let (w, h) = (piece_usb::LCD_WIDTH, piece_usb::LCD_HEIGHT);
    let mut out = format!("P5\n{w} {h}\n255\n").into_bytes();
    out.extend(pixels.iter().map(|&p| 255 - (p & 3) * 85));
    std::fs::write(path, out)?;
    Ok(())
}
