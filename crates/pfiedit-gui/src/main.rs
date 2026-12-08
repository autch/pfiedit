//! pfiedit-gui: graphical front end of pfiedit (prototype).
//!
//! Usage: `pfiedit-gui [IMAGE.pfi] [--dir DIR] [--ku KU.srf]`
//! With the `screenshot` feature: `pfiedit-gui --screenshot OUT.png [IMAGE.pfi] [--dir DIR]`

mod app;
mod assets;
mod backend;
mod capture_dialog;
mod i18n;
mod menus;
mod name_dialog;
#[cfg(feature = "screenshot")]
mod screenshot;
#[cfg(all(test, feature = "screenshot"))]
mod ui_tests;
mod write_dialog;

use std::path::PathBuf;

use gpui_kit::*;

rust_i18n::i18n!("locales", fallback = "en");

use app::{PfiEditor, StartOptions};

struct Args {
    start: StartOptions,
    screenshot: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut args = Args {
        start: StartOptions {
            ku: std::env::var_os("PFIEDIT_KU").map(PathBuf::from),
            ..Default::default()
        },
        screenshot: None,
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        match a.to_str() {
            Some("--dir") => args.start.dir = it.next().map(PathBuf::from),
            Some("--ku") => args.start.ku = it.next().map(PathBuf::from),
            Some("--screenshot") => args.screenshot = it.next().map(PathBuf::from),
            _ => args.start.image = Some(PathBuf::from(a)),
        }
    }
    args
}

/// The size of a new window.
pub const WINDOW_SIZE: Size<Pixels> = size(px(960.), px(600.));

/// Options for a window on the screen. The first window is centred on the primary display; a window opened
/// from another one is moved a little to the lower right of it, as gpui does, so that it does not hide it.
pub fn screen_window_options(from: Option<&Window>, cx: &App) -> WindowOptions {
    const CASCADE: Pixels = px(25.);
    let bounds = match from {
        None => Bounds::centered(None, WINDOW_SIZE, cx),
        Some(window) => {
            let shifted = Bounds::new(window.bounds().origin + point(CASCADE, CASCADE), WINDOW_SIZE);
            match window.display(cx).map(|d| d.visible_bounds()) {
                // Off the display: start again from its top left corner.
                Some(visible) if shifted.right() > visible.right() || shifted.bottom() > visible.bottom() => {
                    Bounds::new(visible.origin, WINDOW_SIZE)
                }
                _ => shifted,
            }
        }
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        focus: true,
        show: true,
        ..Default::default()
    }
}

/// Options for a window of a fixed size, for tests and screenshots.
pub fn window_options(size: Size<Pixels>, show: bool) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Default::default(),
            size,
        })),
        focus: show,
        show,
        ..Default::default()
    }
}

fn main() {
    let args = parse_args();

    if let Some(out) = args.screenshot {
        #[cfg(feature = "screenshot")]
        {
            if let Err(e) = screenshot::capture(args.start, &out) {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "screenshot"))]
        {
            let _ = out;
            eprintln!("error: built without the `screenshot` feature");
            std::process::exit(1);
        }
    }

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            i18n::init(cx);
            menus::install(cx);
            let start = args.start.clone();
            gpui_kit::open_window(screen_window_options(None, cx), cx, move |window, cx| {
                cx.new(|cx| PfiEditor::new(start, window, cx))
            })
            .expect("failed to open the window");
            cx.activate(true);
        });
}
