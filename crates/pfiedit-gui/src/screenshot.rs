//! Render the main window offscreen and save it as a PNG, for development without a display.
//!
//! Linux uses the WGPU renderer (a software Vulkan adapter such as Mesa lavapipe works), macOS uses Metal.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;

use crate::app::{PfiEditor, StartOptions};

pub fn capture(start: StartOptions, out: &Path) -> Result<()> {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(crate::assets::AppAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    // English, as in the README, unless PFIEDIT_LANG=ja asks for the Japanese texts.
    let choice = match std::env::var("PFIEDIT_LANG").as_deref() {
        Ok("ja") => crate::i18n::Choice::Japanese,
        _ => crate::i18n::Choice::English,
    };
    cx.update(|cx| crate::i18n::apply(choice, cx));
    cx.update(crate::menus::install);
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                crate::window_options(crate::WINDOW_SIZE, false),
                cx,
                move |window, cx| cx.new(|cx| PfiEditor::new(start, window, cx)),
            )
        })
        .context("cannot open an offscreen window")?;
    // PFIEDIT_SCREENSHOT_DIALOG opens a dialog: `write` (with a made-up plan), `info`, `rename` (of the first
    // file), `check` or `capture` (a made-up screen); `busy` (the PFFS pane while the device is busy); or the menu of a right click: `pc-menu` (on the last PC entry) or `pffs-menu`; or
    // `places-menu`, the menu of the PC pane's folders and drives; or `switch-ja`, the window drawn in English
    // and then switched to Japanese from the menu (the language must change at once, menus included).
    if let Ok(which) = std::env::var("PFIEDIT_SCREENSHOT_DIALOG") {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            match which.as_str() {
                "write" => view.update(cx, |v, cx| v.open_sample_write_dialog(window, cx)),
                "info" => window.dispatch_action(Box::new(crate::menus::ShowInfo), cx),
                "about" => window.dispatch_action(Box::new(crate::menus::About), cx),
                "check" => window.dispatch_action(Box::new(crate::menus::CheckPffs), cx),
                "rename" => {
                    window.click(("pffs-row", 0usize), cx);
                    window.dispatch_action(Box::new(crate::menus::RenameFile), cx);
                }
                "pc-menu" => {
                    let last = view.read(cx).pc_entry_count().saturating_sub(1);
                    window.right_click(("pc-row", last), cx);
                }
                "pffs-menu" => window.right_click(("pffs-row", 0usize), cx),
                "places-menu" => window.click("pc-places", cx),
                "capture" => view.update(cx, |v, cx| v.open_sample_capture_dialog(window, cx)),
                "busy" => view.update(cx, |v, cx| v.show_sample_busy(cx)),
                "switch-ja" => window.dispatch_action(Box::new(crate::menus::LanguageJapanese), cx),
                other => {
                    eprintln!(
                        "unknown dialog {other:?} (write, info, about, rename, check, capture, busy, pc-menu, pffs-menu, \
                         places-menu, switch-ja)"
                    )
                }
            }
        })
        .context("cannot open the dialog")?;
    }
    // Images are decoded asynchronously: render, let pending tasks finish, then render again.
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .context("cannot render")?;
        cx.run_until_parked();
    }
    let image = cx
        .capture_screenshot(handle)
        .context("offscreen rendering is not available")?;
    image
        .save(out)
        .with_context(|| format!("cannot write {}", out.display()))?;
    println!("saved {} ({}x{})", out.display(), image.width(), image.height());
    Ok(())
}
