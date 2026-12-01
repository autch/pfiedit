//! Checks using real PFI images.
//!
//! Runs when `PFIEDIT_TEST_IMAGES` points to a directory containing .pfi files (subdirectories are searched too).
//! If `PFIEDIT_PFAR` points to `pfar` from piece-emu, the results are cross-checked with the C implementation.
//! Without these variables the tests do nothing and pass.

use std::path::{Path, PathBuf};
use std::process::Command;

use piece_core::{Flash, MasterBlock, Pffs, PfiImage, SECTOR_SIZE};

fn images() -> Vec<PathBuf> {
    let Some(dir) = std::env::var_os("PFIEDIT_TEST_IMAGES") else {
        eprintln!("PFIEDIT_TEST_IMAGES is not set; skipping");
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::from(dir)];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "pfi") {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.canonicalize().ok() == b.canonicalize().ok());
    out
}

fn tmpdir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn open_check_and_read_all() {
    for path in images() {
        let pfi = PfiImage::load(&path).unwrap();
        let mut pffs = Pffs::open(pfi).unwrap();
        let problems = pffs.check();
        for p in &problems {
            eprintln!("{}: {p}", path.display());
        }
        assert!(
            !problems.iter().any(|p| p.is_error()),
            "{}: {problems:?}",
            path.display()
        );
        for f in pffs.files() {
            let data = pffs.read_file(&f.name).unwrap();
            assert_eq!(data.len(), f.size as usize);
        }
        eprintln!(
            "{}: {} files, {} / {} sectors free",
            path.display(),
            pffs.files().len(),
            pffs.free_sectors(),
            pffs.capacity_sectors()
        );
    }
}

#[test]
fn reserialize_preserves_flash() {
    for path in images() {
        let pfi = PfiImage::load(&path).unwrap();
        let back = PfiImage::from_bytes(&pfi.to_bytes()).unwrap();
        assert_eq!(back.data(), pfi.data(), "{}", path.display());
        assert_eq!(back.sysinfo(), pfi.sysinfo());
    }
}

/// The "mark" part of a freshly formatted master block must match the real images.
#[test]
fn format_mark_matches_real_images() {
    for path in images() {
        let mut pfi = PfiImage::load(&path).unwrap();
        let si = *pfi.sysinfo();
        let mut real = vec![0u8; SECTOR_SIZE];
        pfi.read(si.pffs_top, &mut real).unwrap();
        let max_fat = (((si.pffs_end - si.pffs_top) as usize) / SECTOR_SIZE).min(496);
        let ours = MasterBlock::formatted(si.pffs_top, max_fat).to_bytes();
        assert_eq!(&ours[..32], &real[..32], "{}", path.display());
    }
}

fn pfar() -> Option<PathBuf> {
    std::env::var_os("PFIEDIT_PFAR").map(PathBuf::from)
}

/// Files written by pfiedit must be extractable with the C pfar, and vice versa.
#[test]
fn interoperates_with_c_pfar() {
    let Some(pfar) = pfar() else {
        eprintln!("PFIEDIT_PFAR is not set; skipping");
        return;
    };
    let Some(src) = images().into_iter().next() else {
        return;
    };
    let dir = tmpdir("pfar_interop");
    let work = dir.join("work.pfi");

    // write with pfiedit (both overwriting an existing file and creating a new one)
    let payload: Vec<u8> = (0..12345u32).map(|i| (i * 7) as u8).collect();
    let mut pffs = Pffs::open(PfiImage::load(&src).unwrap()).unwrap();
    let existing = pffs.files()[0].name.clone();
    pffs.write_file("ours.bin", &payload).unwrap();
    pffs.write_file(&existing, b"overwritten").unwrap();
    pffs.into_inner().save(&work).unwrap();

    let run = |args: &[&str]| {
        let out = Command::new(&pfar).current_dir(&dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "pfar {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    run(&["work.pfi", "-e", "ours.bin", &existing]);
    assert_eq!(std::fs::read(dir.join("ours.bin")).unwrap(), payload);
    assert_eq!(std::fs::read(dir.join(&existing)).unwrap(), b"overwritten");

    // read what pfar added
    let theirs: Vec<u8> = (0..9000u32).map(|i| (i ^ 0x5a) as u8).collect();
    std::fs::write(dir.join("theirs.dat"), &theirs).unwrap();
    run(&["work.pfi", "-a", "theirs.dat"]);
    let mut pffs = Pffs::open(PfiImage::load(&work).unwrap()).unwrap();
    assert_eq!(pffs.read_file("theirs.dat").unwrap(), theirs);
    assert_eq!(pffs.read_file("ours.bin").unwrap(), payload);
    assert!(!pffs.check().iter().any(|p| p.is_error()), "{:?}", pffs.check());

    // the free space reported by pfar must match
    let listing = run(&["work.pfi", "-l"]);
    let expect = format!("{} sectors", pffs.free_sectors());
    assert!(
        listing.contains(&expect),
        "pfar output does not contain {expect:?}:\n{listing}"
    );
}

/// Check that the .srf files listed in `PFIEDIT_TEST_SRF` (separated by ':') can be parsed.
#[test]
fn parse_real_srf() {
    let Some(list) = std::env::var_os("PFIEDIT_TEST_SRF") else {
        return;
    };
    for path in std::env::split_paths(&list) {
        let data = std::fs::read(&path).unwrap();
        let sections = piece_core::srf::parse_srf(&data).unwrap();
        assert!(!sections.is_empty(), "{}", path.display());
        for s in &sections {
            eprintln!(
                "{}: 0x{:06x}-0x{:06x}",
                path.display(),
                s.addr,
                s.addr + s.data.len() as u32 - 1
            );
        }
    }
}

/// Flatten segments into (address, byte) pairs for comparison.
fn flatten(p: &piece_core::program::Program) -> std::collections::BTreeMap<u32, u8> {
    let mut m = std::collections::BTreeMap::new();
    for s in &p.segments {
        for (i, &b) in s.data.iter().enumerate() {
            m.insert(s.addr + i as u32, b);
        }
    }
    m
}

/// Check that the ELF executables listed in `PFIEDIT_TEST_ELF` (separated by ':') can be parsed.
/// If `PFIEDIT_ELF2SRF` points to elf2srf.py from piece-toolchain-llvm, each ELF is also converted to an
/// .srf and both must place the same bytes at the same addresses.
#[test]
fn parse_real_elf() {
    use piece_core::program::{Program, ProgramFormat};
    let Some(list) = std::env::var_os("PFIEDIT_TEST_ELF") else {
        return;
    };
    let elf2srf = std::env::var_os("PFIEDIT_ELF2SRF");
    let dir = tmpdir("elf2srf");
    for path in std::env::split_paths(&list) {
        let elf = Program::parse(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(elf.format, ProgramFormat::Elf);
        let (start, end) = elf.range();
        eprintln!(
            "{}: {} segments, 0x{start:06x}-0x{:06x}, {} bytes",
            path.display(),
            elf.segments.len(),
            end - 1,
            elf.len()
        );
        let Some(elf2srf) = &elf2srf else { continue };
        let srf_path = dir.join(path.file_name().unwrap()).with_extension("srf");
        let out = Command::new("python3")
            .arg("-I")
            .arg(elf2srf)
            .arg(&path)
            .arg("-o")
            .arg(&srf_path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "elf2srf: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let srf = Program::parse(&std::fs::read(&srf_path).unwrap()).unwrap();
        assert_eq!(srf.format, ProgramFormat::Srf);
        assert!(
            flatten(&elf) == flatten(&srf),
            "{}: ELF and SRF images differ",
            path.display()
        );
    }
}

/// Check the kernel update image format against ppack's output: `PFIEDIT_SDK` points to the P/ECE SDK
/// (its `update/all.img` is `ppack -e -bc02000 all.bin`).
#[test]
fn kernel_image_matches_ppack() {
    let Some(sdk) = std::env::var_os("PFIEDIT_SDK").map(PathBuf::from) else {
        eprintln!("PFIEDIT_SDK is not set; skipping");
        return;
    };
    use piece_core::update::{SYSTEM_TOP, pack_image, unpack_image};
    let all_bin = std::fs::read(sdk.join("update/all.bin")).unwrap();
    let all_img = std::fs::read(sdk.join("update/all.img")).unwrap();
    assert_eq!(unpack_image(&all_img).unwrap(), (SYSTEM_TOP, all_bin.clone()));
    let ours = pack_image(SYSTEM_TOP, &all_bin);
    // Same header as ppack, except the name (ppack leaves it empty, WinPKu writes "pcekn"; ku only
    // follows ofs_data) and resv2 (uninitialized in ppack).
    assert_eq!(ours[..2], all_img[..2]);
    assert_eq!(ours[4..8], all_img[4..8]);
    assert_eq!(ours[12..16], all_img[12..16]);
    assert_eq!(unpack_image(&ours).unwrap().1, all_bin);
    eprintln!("ppack: {} bytes, ours: {} bytes", all_img.len(), ours.len());
}
