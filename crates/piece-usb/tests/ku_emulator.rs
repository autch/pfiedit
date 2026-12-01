//! Runs the bundled ku on the emulator (piece-emu) and checks what it writes into the flash.
//!
//! The emulator has no USB, so ku and the update image are packed into one `.pex` (ku at 0x100000, the
//! image at 0x102c00) and stored as `startup.pex` of a copy of a PFI image; the kernel loads and starts it
//! at boot, and the emulator writes the flash back into the PFI file.
//!
//! Runs when `PFIEDIT_EMU` points to `piece-emu-system` and `PFIEDIT_EMU_PFI` to a PFI image. The system
//! area of `PFIEDIT_EMU_SOURCE` (another PFI image) is written if set, which rewrites the kernel and resets
//! the device; otherwise a byte in the font area is changed, which ku writes without a reset. With
//! `PFIEDIT_EMU_UNMARKED` set, the image lacks the mark pfiedit adds (as with WinPKu), and ku must not
//! write it.

use std::path::PathBuf;
use std::process::Command;

use piece_core::update::{IMAGE_ADDR, SYSTEM_TOP, changed_span, mark_for_pfiedit_ku, pack_image};
use piece_core::{FLASH_TOP, Flash, Pffs, PfiImage};

fn system_area(pfi: &PfiImage) -> Vec<u8> {
    let si = pfi.sysinfo();
    pfi.data()[(SYSTEM_TOP - FLASH_TOP) as usize..(si.pffs_top - FLASH_TOP) as usize].to_vec()
}

#[test]
fn bundled_ku_writes_the_system_area_on_the_emulator() {
    let (Some(emu), Some(base)) = (
        std::env::var_os("PFIEDIT_EMU"),
        std::env::var_os("PFIEDIT_EMU_PFI"),
    ) else {
        eprintln!("PFIEDIT_EMU or PFIEDIT_EMU_PFI is not set; skipping");
        return;
    };
    let base = PfiImage::load(base).unwrap();
    let before = system_area(&base);
    let after = match std::env::var_os("PFIEDIT_EMU_SOURCE") {
        Some(src) => system_area(&PfiImage::load(src).unwrap()),
        None => {
            let mut v = before.clone();
            let i = v.len() - 100; // the last sector before the PFFS, in the font area
            v[i] ^= 0xff;
            v
        }
    };
    let span = changed_span(&before, &after).expect("the source has the same system area");
    let mut image = pack_image(SYSTEM_TOP + span.start as u32, &after[span.clone()]);
    // With PFIEDIT_EMU_UNMARKED, the image is sent as WinPKu would (as made by ppack -e); ku must refuse it.
    let unmarked = std::env::var_os("PFIEDIT_EMU_UNMARKED").is_some();
    if !unmarked {
        mark_for_pfiedit_ku(&mut image);
    }

    let mut sram = vec![0u8; (IMAGE_ADDR - 0x10_0000) as usize + image.len()];
    for s in &piece_usb::bundled_ku().segments {
        let o = (s.addr - 0x10_0000) as usize;
        sram[o..o + s.data.len()].copy_from_slice(&s.data);
    }
    sram[(IMAGE_ADDR - 0x10_0000) as usize..].copy_from_slice(&image);
    let pex = pack_image(0x10_0000, &sram);

    let dir = std::env::temp_dir().join(format!("pfiedit-ku-emu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pfi_path: PathBuf = dir.join("test.pfi");
    let mut pffs = Pffs::open(base).unwrap();
    pffs.write_file("startup.pex", &pex).unwrap();
    let mut pfi = pffs.into_inner();
    pfi.save(&pfi_path).unwrap();
    let pffs_before = pfi.data()[(pfi.sysinfo().pffs_top - FLASH_TOP) as usize..].to_vec();
    let emergency_before = pfi.data()[..(SYSTEM_TOP - FLASH_TOP) as usize].to_vec();

    // ku waits 10 seconds for the A button, then writes: about 800M cycles at 24 MHz are enough.
    let status = Command::new(emu)
        .env("SDL_VIDEO_DRIVER", "dummy")
        .env("SDL_AUDIO_DRIVER", "dummy")
        .args([
            "--no-audio",
            "--writeback-debounce-ms",
            "0",
            "--max-cycles",
            "800000000",
        ])
        .arg(&pfi_path)
        .status()
        .unwrap();
    eprintln!("emulator: {status}");

    let result = PfiImage::load(&pfi_path).unwrap();
    if unmarked {
        assert!(
            system_area(&result) == before,
            "ku wrote an image that pfiedit did not mark"
        );
    } else {
        assert!(
            system_area(&result) == after,
            "the system area was not written as expected"
        );
    }
    assert!(
        result.data()[..(SYSTEM_TOP - FLASH_TOP) as usize] == emergency_before,
        "the emergency kernel was touched"
    );
    assert!(
        result.data()[(result.sysinfo().pffs_top - FLASH_TOP) as usize..] == pffs_before,
        "the PFFS was touched"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
