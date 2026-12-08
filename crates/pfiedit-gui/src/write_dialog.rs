//! The "Write PFI Image to the P/ECE" dialog, the GUI counterpart of WinPKu and `pfiedit write-pfi`.
//!
//! Writing the kernel is the most dangerous operation of pfiedit, so the dialog first reads the device and
//! shows what would change, lets the user choose the parts to write, keeps a full log of what happens and
//! cannot be closed while it writes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use piece_usb::ImageParts;

use crate::app::PfiEditor;
use crate::backend::{self, ImagePlan, Shared, WriteProgress};

/// Messages from the background task, picked up by a timer on the UI thread.
#[derive(Default)]
struct Feed {
    log: Vec<String>,
    status: Option<(String, Option<f32>)>,
}

pub struct WriteImageDialog {
    editor: WeakEntity<PfiEditor>,
    shared: Shared,
    ku: Option<PathBuf>,
    image: Option<PathBuf>,
    plan: Option<Result<ImagePlan, String>>,
    system: bool,
    pffs: bool,
    /// Write a part although it is the same as the device (offered only then).
    force_system: bool,
    force_pffs: bool,
    /// Reading the device or writing to it.
    working: bool,
    log: Vec<SharedString>,
    status: SharedString,
    fraction: Option<f32>,
    feed: Arc<Mutex<Feed>>,
    log_scroll: ScrollHandle,
}

impl WriteImageDialog {
    pub fn open(
        editor: &Entity<PfiEditor>,
        shared: Shared,
        ku: Option<PathBuf>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let view = cx.new(|_| WriteImageDialog {
            editor: editor.downgrade(),
            shared,
            ku,
            image: None,
            plan: None,
            system: true,
            pffs: false,
            force_system: false,
            force_pffs: false,
            working: false,
            log: Vec::new(),
            status: "Choose a PFI image to write.".into(),
            fraction: None,
            feed: Arc::new(Mutex::new(Feed::default())),
            log_scroll: ScrollHandle::new(),
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Write PFI Image to the P/ECE")
                .w(px(760.))
                .close_button(false)
                .overlay_closable(false)
                .keyboard(false)
                // Enter would confirm, and so close, the dialog.
                .on_ok(|_, _, _| false)
                // Offscreen screenshots do not advance animations: open at once there.
                .when(cfg!(feature = "screenshot"), |d| {
                    d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                })
                .child(content.clone())
        });
        view
    }

    /// Open the dialog with a made-up plan and log, to look at it without a device (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn open_sample(editor: &Entity<PfiEditor>, window: &mut Window, cx: &mut App) {
        let view = WriteImageDialog::open(editor, Arc::new(Mutex::new(None)), None, window, cx);
        let plan = ImagePlan {
            image_info: "BIOS v1.29 (2005.05.07), 512 KiB flash, 10 files".into(),
            device_info: "USB 2-1.1, BIOS v1.20".into(),
            system: Ok(Some(0xc0_2000..0xc2_8000)),
            pffs: Ok((0, 88)),
        };
        {
            view.update(cx, |d, cx| {
                d.image = Some(PathBuf::from("/home/user/piece/piece.pfi"));
                for l in [
                    "Image: /home/user/piece/piece.pfi",
                    "  image:  BIOS v1.29 (2005.05.07), 512 KiB flash, 10 files",
                    "  device: USB 2-1.1, BIOS v1.20",
                    "  system area: 0xc02000-0xc27fff differs (38 sectors, rewritten by ku)",
                    "  PFFS: same as the device (88 sectors), nothing to write",
                    "Writing started",
                    "Comparing the system area with the device",
                    "ku is running: it rewrites 0xc02000-0xc27fff (38 sectors, 103504 byte image)",
                    "Press A on the P/ECE (or wait 10 seconds). Do not disconnect or reset it while it writes.",
                    "The P/ECE restarts when the kernel has been written.",
                ] {
                    d.log(l);
                }
                d.plan = Some(Ok(plan));
                d.working = true;
                d.status = "ku is running: press A on the P/ECE (or wait 10 s) — 4 s".into();
                d.fraction = Some(0.05);
                cx.notify();
            });
        }
    }

    fn log(&mut self, line: impl Into<SharedString>) {
        self.log.push(line.into());
        self.log_scroll.scroll_to_bottom();
    }

    fn choose_image(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose the PFI image to write".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(image) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| this.analyze(image, cx)).ok();
        })
        .detach();
    }

    /// Read the device and work out what would change.
    fn analyze(&mut self, image: PathBuf, cx: &mut Context<Self>) {
        if !self.claim_editor(cx) {
            return;
        }
        self.image = Some(image.clone());
        self.plan = None;
        self.working = true;
        self.status = "Reading the P/ECE to compare it with the image…".into();
        self.fraction = None;
        self.log(format!("Image: {}", image.display()));
        cx.notify();
        let shared = self.shared.clone();
        let task = cx.background_executor().spawn(async move {
            let mut slot = shared.lock().unwrap();
            backend::plan_image_write(&mut slot, &image).map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let plan = task.await;
            this.update(cx, |this, cx| {
                this.working = false;
                this.release_editor(None, cx);
                match &plan {
                    Ok(p) => {
                        this.log(format!("  image:  {}", p.image_info));
                        this.log(format!("  device: {}", p.device_info));
                        this.log(format!("  system area: {}", system_text(&p.system)));
                        this.log(format!("  PFFS: {}", pffs_text(&p.pffs)));
                        this.system = matches!(p.system, Ok(Some(_)));
                        this.pffs = false;
                        this.force_system = false;
                        this.force_pffs = false;
                        this.status = "Choose what to write, then press Write.".into();
                    }
                    Err(e) => {
                        this.log(format!("Error: {e}"));
                        this.status = "The image cannot be written.".into();
                    }
                }
                this.plan = Some(plan);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn parts(&self) -> ImageParts {
        ImageParts {
            system: self.system,
            pffs: self.pffs,
        }
    }

    /// The parts to write whole although they are the same as the device.
    fn forced(&self) -> ImageParts {
        ImageParts {
            system: self.system && self.force_system,
            pffs: self.pffs && self.force_pffs,
        }
    }

    fn can_write(&self) -> bool {
        let Some(Ok(plan)) = &self.plan else {
            return false;
        };
        // A part that is the same as the device is written only when forced.
        let system = self.system && (matches!(plan.system, Ok(Some(_))) || self.force_system);
        let pffs = self.pffs && (matches!(plan.pffs, Ok((n, _)) if n > 0) || self.force_pffs);
        !self.working
            && (system || pffs)
            && (!self.system || plan.system.is_ok())
            && (!self.pffs || plan.pffs.is_ok())
    }

    fn confirm_and_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let forced = self.forced();
        let mut detail = String::from("pfiedit will write to the P/ECE:\n");
        if self.system {
            detail.push_str(if forced.system {
                "\n• The whole system area (kernel and fonts), although it is the same"
            } else {
                "\n• The system area (kernel and fonts)"
            });
        }
        if self.pffs {
            detail.push_str(if forced.pffs {
                "\n• The PFFS, erasing and writing every sector although it is the same: \
                 EVERY FILE ON THE P/ECE IS REPLACED"
            } else {
                "\n• The PFFS: EVERY FILE ON THE P/ECE IS REPLACED"
            });
        }
        detail.push_str("\n\nDo not disconnect or reset the P/ECE until pfiedit reports that it is done.");
        let answer = window.prompt(
            PromptLevel::Warning,
            "Write the PFI image to the P/ECE?",
            Some(&detail),
            &["Write", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| this.write(cx)).ok();
        })
        .detach();
    }

    fn write(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.image.clone() else { return };
        if !self.claim_editor(cx) {
            return;
        }
        let parts = self.parts();
        let forced = self.forced();
        self.working = true;
        self.log("Writing started");
        self.status = "Writing…".into();
        cx.notify();

        let feed = self.feed.clone();
        *feed.lock().unwrap() = Feed::default();
        self.poll_feed(cx);

        let shared = self.shared.clone();
        let ku = self.ku.clone();
        let task = cx.background_executor().spawn(async move {
            let mut slot = shared.lock().unwrap();
            backend::write_image(&mut slot, &image, parts, forced, ku.as_deref(), |p| {
                let mut f = feed.lock().unwrap();
                match p {
                    WriteProgress::Log(line) => f.log.push(line),
                    WriteProgress::Status(s, frac) => f.status = Some((s, frac)),
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.take_feed();
                this.working = false;
                this.fraction = None;
                match result {
                    Ok(report) => {
                        this.log(format!("Done: {}", report.message));
                        this.status = "Done. The dialog can be closed.".into();
                        this.release_editor(Some(Ok(report)), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        this.log(format!("Error: {msg}"));
                        this.status = "Writing failed; see the log.".into();
                        this.release_editor(Some(Err(msg)), cx);
                    }
                }
                // The device may have changed (a new kernel): compare again before another write.
                this.plan = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn take_feed(&mut self) {
        let (lines, status) = {
            let mut f = self.feed.lock().unwrap();
            (std::mem::take(&mut f.log), f.status.take())
        };
        for l in lines {
            self.log(l);
        }
        if let Some((s, frac)) = status {
            self.status = s.into();
            self.fraction = frac;
        }
    }

    fn poll_feed(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let running = this
                    .update(cx, |this, cx| {
                        this.take_feed();
                        cx.notify();
                        this.working
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    /// Keep the main window from using the device while the dialog does.
    fn claim_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = self
            .editor
            .update(cx, |e, cx| e.begin_external(cx))
            .unwrap_or(false);
        if !ok {
            self.log("Another operation is running; try again when it has finished.");
            cx.notify();
        }
        ok
    }

    fn release_editor(&mut self, result: Option<Result<backend::Report, String>>, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.end_external(result, cx)).ok();
    }
}

fn system_text(s: &Result<Option<std::ops::Range<u32>>, String>) -> String {
    match s {
        Ok(None) => "same as the device, nothing to write".into(),
        Ok(Some(r)) => format!(
            "0x{:06x}-0x{:06x} differs ({} sectors, rewritten by ku)",
            r.start,
            r.end - 1,
            (r.end - r.start) as usize / piece_core::SECTOR_SIZE
        ),
        Err(e) => format!("cannot be written: {e}"),
    }
}

fn pffs_text(s: &Result<(usize, usize), String>) -> String {
    match s {
        Ok((0, total)) => format!("same as the device ({total} sectors), nothing to write"),
        Ok((differ, total)) => format!("{differ} of {total} sectors differ; every file is replaced"),
        Err(e) => format!("cannot be written: {e}"),
    }
}

impl Render for WriteImageDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let plan = self.plan.as_ref().and_then(|p| p.as_ref().ok());
        let working = self.working;
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(div().flex_1().child(value))
        };
        let image_text = self
            .image
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(none)".into());
        let system_ok = plan.is_some_and(|p| p.system.is_ok());
        let pffs_ok = plan.is_some_and(|p| p.pffs.is_ok());
        // "Same as the device" is the only case where writing anyway is offered; a layout mismatch is final.
        let system_same = plan.is_some_and(|p| matches!(p.system, Ok(None)));
        let pffs_same = plan.is_some_and(|p| matches!(p.pffs, Ok((0, _))));

        div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(row(
                        "Device",
                        plan.map(|p| p.device_info.clone()).unwrap_or_default(),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .w(px(80.))
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child("Image"),
                            )
                            .child(div().flex_1().truncate().child(image_text))
                            .child(
                                Button::new("choose-image")
                                    .label("Choose…")
                                    .small()
                                    .disabled(working)
                                    .on_click(cx.listener(|this, _, _, cx| this.choose_image(cx))),
                            ),
                    )
                    .child(row("", plan.map(|p| p.image_info.clone()).unwrap_or_default())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        Checkbox::new("part-system")
                            .label(format!(
                                "System area (kernel and fonts): {}",
                                plan.map(|p| system_text(&p.system)).unwrap_or_default()
                            ))
                            .checked(self.system)
                            .disabled(working || !system_ok)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.system = *checked;
                                if !*checked {
                                    this.force_system = false;
                                }
                                cx.notify();
                            })),
                    )
                    .when(system_same, |d| {
                        d.child(
                            div().pl_6().child(
                                Checkbox::new("force-system")
                                    .label("Write anyway: send the whole system area to ku")
                                    .checked(self.force_system)
                                    .disabled(working)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.force_system = *checked;
                                        if *checked {
                                            this.system = true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .child(
                        Checkbox::new("part-pffs")
                            .label(format!(
                                "PFFS (files): {}",
                                plan.map(|p| pffs_text(&p.pffs)).unwrap_or_default()
                            ))
                            .checked(self.pffs)
                            .disabled(working || !pffs_ok)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.pffs = *checked;
                                if !*checked {
                                    this.force_pffs = false;
                                }
                                cx.notify();
                            })),
                    )
                    .when(pffs_same, |d| {
                        d.child(
                            div().pl_6().child(
                                Checkbox::new("force-pffs")
                                    .label("Write anyway: erase and write every sector of the PFFS")
                                    .checked(self.force_pffs)
                                    .disabled(working)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.force_pffs = *checked;
                                        if *checked {
                                            this.pffs = true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                    })
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "The PFFS is written first. The system area is written by ku: press A on the P/ECE \
                         when it asks; the P/ECE restarts when the kernel has been written and pfiedit reads \
                         it back to confirm. The emergency kernel in the first two sectors is never written.",
                    )),
            )
            .child(
                div()
                    .id("write-log")
                    .h(px(180.))
                    .overflow_y_scroll()
                    .track_scroll(&self.log_scroll)
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .font_family("monospace")
                    .text_xs()
                    .children(self.log.iter().map(|l| div().child(l.clone()))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().truncate().child(self.status.clone()))
                    .when(working, |d| {
                        d.child(
                            div().w(px(160.)).child(
                                Progress::new("write-progress").value(self.fraction.unwrap_or(0.) * 100.),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("write-close")
                            .label("Close")
                            .disabled(working)
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("write-start")
                            .label("Write")
                            .danger()
                            .disabled(!self.can_write())
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_and_write(window, cx))),
                    ),
            )
    }
}
