//! 実際の PFI イメージを使った検証。
//!
//! 環境変数 `PFIEDIT_TEST_IMAGES` に .pfi を含むディレクトリ（サブディレクトリも探す）を指定すると実行される。
//! `PFIEDIT_PFAR` に piece-emu の `pfar` のパスを指定すると、C 実装との相互検証も行う。
//! どちらも未設定ならテストは何もせずに成功する。

use std::path::{Path, PathBuf};
use std::process::Command;

use piece_core::{Flash, MasterBlock, Pffs, PfiImage, SECTOR_SIZE};

fn images() -> Vec<PathBuf> {
    let Some(dir) = std::env::var_os("PFIEDIT_TEST_IMAGES") else {
        eprintln!("PFIEDIT_TEST_IMAGES が未設定のためスキップ");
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

/// 初期化したマスターブロックの「マーク」部分が、実イメージと同じになること。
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

/// こちらで書いたファイルを C の pfar で取り出せること、その逆もできること。
#[test]
fn interoperates_with_c_pfar() {
    let Some(pfar) = pfar() else {
        eprintln!("PFIEDIT_PFAR が未設定のためスキップ");
        return;
    };
    let Some(src) = images().into_iter().next() else {
        return;
    };
    let dir = tmpdir("pfar_interop");
    let work = dir.join("work.pfi");

    // こちらで書き込む（既存ファイルの上書きと新規の両方）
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

    // pfar で追加したものをこちらで読む
    let theirs: Vec<u8> = (0..9000u32).map(|i| (i ^ 0x5a) as u8).collect();
    std::fs::write(dir.join("theirs.dat"), &theirs).unwrap();
    run(&["work.pfi", "-a", "theirs.dat"]);
    let mut pffs = Pffs::open(PfiImage::load(&work).unwrap()).unwrap();
    assert_eq!(pffs.read_file("theirs.dat").unwrap(), theirs);
    assert_eq!(pffs.read_file("ours.bin").unwrap(), payload);
    assert!(!pffs.check().iter().any(|p| p.is_error()), "{:?}", pffs.check());

    // 空き容量の表示が一致すること
    let listing = run(&["work.pfi", "-l"]);
    let expect = format!("{} sectors", pffs.free_sectors());
    assert!(
        listing.contains(&expect),
        "pfar の出力に {expect:?} がありません:\n{listing}"
    );
}

/// `PFIEDIT_TEST_SRF` に ':' 区切りで .srf を指定すると、解析できることを確かめる。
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
