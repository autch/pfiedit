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
    cx.update(crate::menus::install);
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                crate::window_options(size(px(960.), px(600.)), false),
                cx,
                move |window, cx| cx.new(|cx| PfiEditor::new(start, window, cx)),
            )
        })
        .context("cannot open an offscreen window")?;
    // PFIEDIT_SCREENSHOT_DIALOG=write shows the write dialog with a made-up plan.
    if std::env::var("PFIEDIT_SCREENSHOT_DIALOG").as_deref() == Ok("write") {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| v.open_sample_write_dialog(window, cx))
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
