//! The "Capture Screen" dialog (`pfiedit capture`): shows the screen of the P/ECE and saves it as a PNG.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use crate::app::PfiEditor;
use crate::backend::{self, Shared};

/// How much the screen (128x88) is enlarged in the dialog.
const VIEW_SCALE: usize = 4;

pub struct CaptureDialog {
    editor: WeakEntity<PfiEditor>,
    shared: Shared,
    /// Folder offered when saving.
    dir: PathBuf,
    /// The dots of the last capture (levels 0-3).
    levels: Option<Vec<u8>>,
    image: Option<Arc<Image>>,
    status: SharedString,
    working: bool,
    /// Captures so far, for the suggested file names.
    count: usize,
}

impl CaptureDialog {
    pub fn open(editor: &Entity<PfiEditor>, shared: Shared, dir: PathBuf, window: &mut Window, cx: &mut App) {
        let view = Self::open_view(editor, shared, dir, window, cx);
        // This runs inside an update of the editor (a menu action), and capturing updates the editor to
        // mark it busy: start after the current update has finished.
        cx.defer(move |cx| view.update(cx, |d, cx| d.capture(cx)));
    }

    /// Open the dialog with a made-up screen, to look at it without a device (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn open_sample(editor: &Entity<PfiEditor>, window: &mut Window, cx: &mut App) {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(None));
        let view = Self::open_view(editor, shared, PathBuf::from("."), window, cx);
        let (w, h) = (piece_usb::LCD_WIDTH, piece_usb::LCD_HEIGHT);
        // Four gray bands with a black frame.
        let levels: Vec<u8> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                    3
                } else {
                    (x * 4 / w) as u8
                }
            })
            .collect();
        let png = backend::lcd_png(&levels, VIEW_SCALE).unwrap();
        view.update(cx, |d, cx| {
            d.levels = Some(levels);
            d.image = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
            d.count = 1;
            d.status = t!("capture.captured").into();
            cx.notify();
        });
    }

    fn open_view(
        editor: &Entity<PfiEditor>,
        shared: Shared,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let view = cx.new(|_| CaptureDialog {
            editor: editor.downgrade(),
            shared,
            dir,
            levels: None,
            image: None,
            status: "".into(),
            working: false,
            count: 0,
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("capture.title"))
                .w(px((piece_usb::LCD_WIDTH * VIEW_SCALE) as f32 + 64.))
                .when(cfg!(feature = "screenshot"), |d| {
                    d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                })
                .child(content.clone())
        });
        view
    }

    fn capture(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let claimed = self
            .editor
            .update(cx, |e, cx| e.begin_external(cx))
            .unwrap_or(false);
        if !claimed {
            self.status = t!("capture.busy").into();
            cx.notify();
            return;
        }
        self.working = true;
        self.status = t!("capture.capturing").into();
        cx.notify();
        let shared = self.shared.clone();
        let task = cx.background_executor().spawn(async move {
            let mut slot = shared.lock().unwrap();
            let levels = backend::capture(&mut slot)?;
            let png = backend::lcd_png(&levels, VIEW_SCALE)?;
            anyhow::Ok((levels, png))
        });
        // Released through its own handle: the dialog may have been closed meanwhile.
        let editor = self.editor.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            editor.update(cx, |e, cx| e.end_external_quietly(cx)).ok();
            this.update(cx, |this, cx| {
                this.working = false;
                match result {
                    Ok((levels, png)) => {
                        this.levels = Some(levels);
                        this.image = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                        this.count += 1;
                        this.status = t!("capture.captured").into();
                    }
                    Err(e) => this.status = t!("status.error", error = format!("{e:#}")).into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(levels) = self.levels.clone() else { return };
        let name = format!("piece{:03}.png", self.count);
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let answer = crate::app::prompt_save_path(&this, cx, dir, &name).await;
            let (path, message) = crate::app::describe_save_answer(answer);
            let Some(path) = path else {
                this.update(cx, |this, cx| {
                    this.status = message.unwrap_or_default().into();
                    cx.notify();
                })
                .ok();
                return;
            };
            let result = backend::lcd_png(&levels, 1).and_then(|png| {
                std::fs::write(&path, png)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", t!("err.cannot_write", path = path.display())))
            });
            this.update(cx, |this, cx| {
                this.status = match result {
                    Ok(()) => t!("capture.saved", path = path.display()).into(),
                    Err(e) => t!("status.error", error = format!("{e:#}")).into(),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for CaptureDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (w, h) = (
            (piece_usb::LCD_WIDTH * VIEW_SCALE) as f32,
            (piece_usb::LCD_HEIGHT * VIEW_SCALE) as f32,
        );
        let screen: AnyElement = match &self.image {
            Some(image) => img(image.clone()).w(px(w)).h(px(h)).into_any_element(),
            None => div().w(px(w)).h(px(h)).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .id("capture-screen")
                    .flex()
                    .justify_center()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(screen),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(self.status.clone()),
                    )
                    .child(
                        Button::new("capture-again")
                            .label(t!("capture.again"))
                            .disabled(self.working)
                            .on_click(cx.listener(|this, _, _, cx| this.capture(cx))),
                    )
                    .child(
                        Button::new("capture-save")
                            .label(t!("capture.save"))
                            .primary()
                            .disabled(self.working || self.levels.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("capture-close")
                            .label(t!("toolbar.close"))
                            .disabled(self.working)
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    ),
            )
    }
}
