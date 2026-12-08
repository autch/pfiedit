//! UI tests driving the real window with simulated pointer input (needs the `screenshot` feature).

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::test::{TestAppContextExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Modifiers, TestAppContext, px, size};
use piece_core::{FlashSize, Pffs, PfiImage};

use crate::app::{PfiEditor, StartOptions};

/// A fresh PFI with one file, and a PC directory with one file.
fn fixture(name: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("pfiedit-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let pc = root.join("pc");
    std::fs::create_dir_all(&pc).unwrap();
    std::fs::write(pc.join("hello.txt"), b"hello from the PC").unwrap();

    let mut all = vec![0u8; 64];
    all[8..28].copy_from_slice(b"Piece Kernel Program");
    let pfi = PfiImage::from_all_bin(&all, FlashSize::K512).unwrap();
    let mut pffs = Pffs::format(pfi).unwrap();
    pffs.write_file("on_pece.dat", b"hello from the P/ECE").unwrap();
    let image = root.join("test.pfi");
    pffs.into_inner().save(&image).unwrap();
    (image, pc)
}

fn files_in(image: &Path) -> Vec<String> {
    let pffs = Pffs::open(PfiImage::load(image).unwrap()).unwrap();
    pffs.files().into_iter().map(|f| f.name).collect()
}

fn open(cx: &mut TestAppContext, image: &Path, pc: &Path) -> (AnyWindowHandle, Entity<PfiEditor>) {
    let start = StartOptions {
        image: Some(image.to_path_buf()),
        dir: Some(pc.to_path_buf()),
        ku: None,
    };
    cx.update(gpui_kit::init);
    // The tests look at the English texts.
    cx.update(|cx| crate::i18n::apply(crate::i18n::Choice::English, cx));
    cx.update(crate::menus::install);
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            crate::window_options(size(px(960.), px(600.)), false),
            cx,
            move |window, cx| cx.new(|cx| PfiEditor::new(start, window, cx)),
        )
        .unwrap()
    });
    (handle, view)
}

#[gpui_kit::test]
async fn dragging_a_pc_file_onto_the_pffs_writes_it(cx: &mut TestAppContext) {
    let (image, pc) = fixture("put");
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(("pc-row", 0usize), "pffs-drop", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |window, _| {
        window.try_find(("pffs-row", 1usize)).is_some()
    })
    .await;
    assert_eq!(files_in(&image), vec!["on_pece.dat", "hello.txt"]);
}

#[gpui_kit::test]
async fn dragging_a_pffs_file_onto_the_pc_pane_copies_it(cx: &mut TestAppContext) {
    let (image, pc) = fixture("get");
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(("pffs-row", 0usize), "pc-drop", cx);
    })
    .unwrap();
    let copied = pc.join("on_pece.dat");
    cx.wait_for(handle, Duration::from_secs(5), |_, _| copied.exists())
        .await;
    assert_eq!(std::fs::read(&copied).unwrap(), b"hello from the P/ECE");
}

#[gpui_kit::test]
async fn deleting_asks_for_confirmation(cx: &mut TestAppContext) {
    let (image, pc) = fixture("delete");
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("pffs-row", 0usize), cx);
        window.click("delete", cx);
    })
    .unwrap();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Delete");
    cx.wait_for(handle, Duration::from_secs(5), |window, _| {
        window.try_find(("pffs-row", 0usize)).is_none()
    })
    .await;
    assert!(files_in(&image).is_empty());
}

#[gpui_kit::test]
async fn files_that_fit_by_bytes_but_not_by_sectors_are_refused(cx: &mut TestAppContext) {
    let (image, pc) = fixture("nofit");
    // Leave exactly one free sector, then try to write two 10-byte files (two sectors).
    {
        let mut pffs = Pffs::open(PfiImage::load(&image).unwrap()).unwrap();
        let fill = (pffs.free_sectors() - 1) * piece_core::SECTOR_SIZE;
        pffs.write_file("big.dat", &vec![0x55; fill]).unwrap();
        pffs.into_inner().save(&image).unwrap();
    }
    std::fs::remove_file(pc.join("hello.txt")).unwrap();
    std::fs::write(pc.join("a.txt"), [1; 10]).unwrap();
    std::fs::write(pc.join("b.txt"), [2; 10]).unwrap();
    let before = std::fs::read(&image).unwrap();

    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("pc-row", 0usize), cx);
        window.click_with_modifiers(("pc-row", 1usize), Modifiers::shift(), cx);
        window.drag_to(("pc-row", 0usize), "pffs-drop", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Error")
    })
    .await;
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.contains("2 sectors needed, 1 free"), "{status}");
    assert_eq!(std::fs::read(&image).unwrap(), before, "nothing may be written");
}

#[gpui_kit::test]
async fn dragging_a_file_set_writes_the_files_it_lists(cx: &mut TestAppContext) {
    let (image, pc) = fixture("pfs");
    std::fs::write(pc.join("extra.dat"), b"extra").unwrap();
    std::fs::write(pc.join("set.pfs"), b"hello.txt\r\nextra.dat\r\n").unwrap();
    let (handle, view) = open(cx, &image, &pc);
    // The PC pane lists extra.dat, hello.txt, set.pfs.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(("pc-row", 2usize), "pffs-drop", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |window, _| {
        window.try_find(("pffs-row", 2usize)).is_some()
    })
    .await;
    assert_eq!(files_in(&image), vec!["on_pece.dat", "hello.txt", "extra.dat"]);
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.contains("from set.pfs"), "{status}");
}

#[gpui_kit::test]
async fn the_write_dialog_opens(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (image, pc) = fixture("dialog");
    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_sample_write_dialog(window, cx));
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("write-start").is_some(),
            "the Write button is shown"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn renaming_takes_the_name_typed_in_the_dialog(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (image, pc) = fixture("rename");
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("pffs-row", 0usize), cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "f2");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert!(window.has_active_dialog(cx)))
        .unwrap();
    // The field starts with the old name; replace it.
    cx.simulate_keystrokes(
        handle,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    cx.simulate_input(handle, "Bad Name");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.has_active_dialog(cx), "an invalid name is not accepted")
    })
    .unwrap();
    cx.simulate_keystrokes(
        handle,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    cx.simulate_input(handle, "renamed.dat");
    cx.simulate_keystrokes(handle, "enter");
    cx.wait_for(handle, Duration::from_secs(5), |_, _| {
        files_in(&image) == vec!["renamed.dat"]
    })
    .await;
}

#[gpui_kit::test]
async fn formatting_asks_and_empties_the_pffs(cx: &mut TestAppContext) {
    let (image, pc) = fixture("format");
    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::menus::FormatPffs), cx);
    })
    .unwrap();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Format");
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Formatted")
    })
    .await;
    assert!(files_in(&image).is_empty());
}

#[gpui_kit::test]
async fn checking_shows_the_result(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (image, pc) = fixture("check");
    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::menus::CheckPffs), cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Check:")
    })
    .await;
    assert_eq!(
        view.read_with(cx, |v, _| v.status_text()),
        "Check: no problems found"
    );
    cx.update_window(handle, |_, window, cx| assert!(window.has_active_dialog(cx)))
        .unwrap();
}

#[gpui_kit::test]
async fn defragmenting_puts_files_in_consecutive_sectors(cx: &mut TestAppContext) {
    let (image, pc) = fixture("defrag");
    // Fill the PFFS with one-sector files, free two sectors apart and write a file that has to be spread.
    let mut pffs = Pffs::open(PfiImage::load(&image).unwrap()).unwrap();
    pffs.delete_file("on_pece.dat").unwrap();
    let n = pffs.free_sectors();
    pffs.batch(|b| (0..n).try_for_each(|i| b.write_file(&format!("f{i}"), &[1])))
        .unwrap();
    pffs.batch(|b| {
        b.delete_file("f0")?;
        b.delete_file("f2")?;
        b.write_file("spread", &[2; 5000])
    })
    .unwrap();
    assert_eq!(pffs.check().len(), 1);
    pffs.into_inner().save(&image).unwrap();

    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::menus::DefragPffs), cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Defragmented")
    })
    .await;
    let mut pffs = Pffs::open(PfiImage::load(&image).unwrap()).unwrap();
    assert!(pffs.check().is_empty());
    assert_eq!(pffs.read_file("spread").unwrap(), vec![2; 5000]);
}

#[gpui_kit::test]
async fn the_pc_context_menu_writes_the_file(cx: &mut TestAppContext) {
    let (image, pc) = fixture("pcmenu");
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(("pc-row", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some(), "the menu is open");
        // Items: Open, Write to P/ECE, ...
        window.click(1usize, cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(5), |window, _| {
        window.try_find(("pffs-row", 1usize)).is_some()
    })
    .await;
    assert_eq!(files_in(&image), vec!["on_pece.dat", "hello.txt"]);
}

#[gpui_kit::test]
async fn the_delete_key_acts_on_the_pffs_pane_only(cx: &mut TestAppContext) {
    let (image, pc) = fixture("activepane");
    let (handle, _) = open(cx, &image, &pc);
    // Select a PFFS file, then click in the PC pane: Delete must not offer to delete the PFFS file.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("pffs-row", 0usize), cx);
        window.click(("pc-row", 0usize), cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "delete");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "Delete in the PC pane does nothing");
    // Back in the PFFS pane, Delete asks.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(("pffs-row", 0usize), cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "delete");
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    assert_eq!(files_in(&image), vec!["on_pece.dat"]);
}

/// Drop paths from the OS file manager onto an element.
fn drop_external(
    window: &mut gpui_kit::Window,
    target: &'static str,
    paths: Vec<PathBuf>,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::{ExternalPaths, FileDropEvent, PlatformInput};
    let position = window.find(target).bounds().center();
    window.dispatch_event(
        PlatformInput::FileDrop(FileDropEvent::Entered {
            position,
            paths: ExternalPaths(paths.into_iter().collect()),
        }),
        cx,
    );
    window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Submit { position }), cx);
}

#[gpui_kit::test]
async fn dropping_a_folder_on_the_pc_pane_opens_it(cx: &mut TestAppContext) {
    let (image, pc) = fixture("dropdir");
    let sub = pc.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("inner.dat"), b"x").unwrap();
    let (handle, view) = open(cx, &image, &pc);
    // A file is refused with a message.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        drop_external(window, "pc-drop", vec![pc.join("hello.txt")], cx);
    })
    .unwrap();
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.starts_with("Only a folder"), "{status}");
    // A folder is opened.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        drop_external(window, "pc-drop", vec![sub.clone()], cx);
    })
    .unwrap();
    assert_eq!(view.read_with(cx, |v, _| v.pc_entry_count()), 1);
    assert_eq!(files_in(&image), vec!["on_pece.dat"], "nothing is written");
}

#[gpui_kit::test]
async fn dropping_a_folder_on_the_pffs_pane_asks_then_writes_its_files(cx: &mut TestAppContext) {
    let (image, pc) = fixture("dropdirpffs");
    let dir = pc.join("game");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("game.pex"), b"pex").unwrap();
    std::fs::write(dir.join("game.dat"), b"dat").unwrap();
    std::fs::write(dir.join("sub").join("skipped.dat"), b"no").unwrap();
    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        drop_external(window, "pffs-drop", vec![dir.clone()], cx);
    })
    .unwrap();
    assert!(cx.has_pending_prompt(), "a folder asks first");
    cx.simulate_prompt_answer("Write");
    cx.wait_for(handle, Duration::from_secs(5), |window, _| {
        window.try_find(("pffs-row", 2usize)).is_some()
    })
    .await;
    // Listed by name, without the subfolder.
    assert_eq!(files_in(&image), vec!["on_pece.dat", "game.dat", "game.pex"]);
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.contains("from game"), "{status}");
}

#[gpui_kit::test]
async fn cancelling_a_folder_drop_writes_nothing(cx: &mut TestAppContext) {
    let (image, pc) = fixture("dropdircancel");
    // Drag the folder from the PC pane (rows: sub, hello.txt).
    std::fs::create_dir_all(pc.join("sub")).unwrap();
    std::fs::write(pc.join("sub").join("a.dat"), b"a").unwrap();
    let before = std::fs::read(&image).unwrap();
    let (handle, _) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(("pc-row", 0usize), "pffs-drop", cx);
    })
    .unwrap();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(std::fs::read(&image).unwrap(), before);
}

#[gpui_kit::test]
async fn a_new_image_is_created_from_all_bin_and_opened(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("pfiedit-ui-mkpfi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut all = vec![0u8; 64];
    all[8..28].copy_from_slice(b"Piece Kernel Program");
    let all_bin = root.join("all.bin");
    std::fs::write(&all_bin, &all).unwrap();
    let out = root.join("new.pfi");

    let start = StartOptions {
        image: None,
        dir: Some(root.clone()),
        ku: None,
    };
    cx.update(gpui_kit::init);
    // The tests look at the English texts.
    cx.update(|cx| crate::i18n::apply(crate::i18n::Choice::English, cx));
    cx.update(crate::menus::install);
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            crate::window_options(size(px(960.), px(600.)), false),
            cx,
            move |window, cx| cx.new(|cx| PfiEditor::new(start, window, cx)),
        )
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::menus::NewImage), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![all_bin.clone()]));
    cx.run_until_parked();
    cx.simulate_prompt_answer("512 KiB");
    cx.run_until_parked();
    cx.simulate_new_path_selection(|_| Some(out.clone()));
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Created")
    })
    .await;
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.contains("an empty PFFS"), "{status}");
    assert!(files_in(&out).is_empty());
    assert_eq!(PfiImage::load(&out).unwrap().data().len(), 512 << 10);
    // The new image is open in the window.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pffs-drop").is_some());
    })
    .unwrap();
    assert!(view.read_with(cx, |v, _| v.is_open()));
}

#[gpui_kit::test]
async fn the_capture_dialog_opens_from_an_action(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (image, pc) = fixture("capture");
    let (handle, view) = open(cx, &image, &pc);
    // Opened inside an update of the editor, as a menu action is: this used to panic.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_capture_dialog_for_test(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    // Without a device the capture fails, and the editor is free again.
    assert_eq!(view.read_with(cx, |v, _| v.status_text()), "Ready");
}

#[gpui_kit::test]
async fn the_pffs_pane_is_covered_while_the_device_is_busy(cx: &mut TestAppContext) {
    let (image, pc) = fixture("busy");
    let (handle, view) = open(cx, &image, &pc);
    // A PFI image is not covered.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pffs-busy").is_none());
        view.update(cx, |v, cx| v.show_sample_busy(cx));
        window.render_frame(cx);
        assert!(
            window.try_find("pffs-busy").is_some(),
            "covered while the device is busy"
        );
        // Clicks do not reach the rows under the cover.
        window.click("pffs-busy", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn save_flash_asks_for_a_path_then_reads_the_device(cx: &mut TestAppContext) {
    let (image, pc) = fixture("rip");
    let (handle, view) = open(cx, &image, &pc);
    let out = pc.join("ripped.pfi");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Pretend a device is open, so that the action gets as far as the device.
        view.update(cx, |v, _| v.pretend_device_for_test());
        window.dispatch_action(Box::new(crate::menus::SaveFlashAsPfi), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_new_path_selection(|_| Some(out.clone()));
    cx.wait_for(handle, Duration::from_secs(5), |_, cx| {
        view.read(cx).status_text().starts_with("Error")
    })
    .await;
    let status = view.read_with(cx, |v, _| v.status_text());
    assert!(status.contains("connect a P/ECE first"), "{status}");
}

#[gpui_kit::test]
async fn double_clicking_the_parent_row_goes_up(cx: &mut TestAppContext) {
    let (image, pc) = fixture("parentrow");
    let (handle, view) = open(cx, &image, &pc);
    assert_eq!(view.read_with(cx, |v, _| v.pc_entry_count()), 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click("pc-parent-row", cx);
    })
    .unwrap();
    // The fixture's root holds the PC folder and the image.
    assert_eq!(view.read_with(cx, |v, _| v.pc_entry_count()), 2);
}

#[gpui_kit::test]
async fn the_places_menu_opens_the_home_folder(cx: &mut TestAppContext) {
    let (image, pc) = fixture("places");
    let (handle, view) = open(cx, &image, &pc);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("pc-places", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some(), "the menu is open");
        // The first item is Home.
        window.click(0usize, cx);
    })
    .unwrap();
    assert_eq!(Some(view.read_with(cx, |v, _| v.pc_dir())), dirs::home_dir());
}
