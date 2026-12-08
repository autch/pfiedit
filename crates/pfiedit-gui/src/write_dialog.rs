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
use rust_i18n::t;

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
            status: t!("write.choose").into(),
            fraction: None,
            feed: Arc::new(Mutex::new(Feed::default())),
            log_scroll: ScrollHandle::new(),
        });
        let content = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("write.title"))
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
            image_info: t!(
                "plan.image_info",
                bios = "1.29",
                date = "2005.05.07",
                kib = 512,
                files = crate::app::count(10, crate::app::Unit::File)
            )
            .into(),
            device_info: t!("plan.device_info", location = "2-1.1", bios = "1.20").into(),
            system: Ok(Some(0xc0_2000..0xc2_8000)),
            pffs: Ok((0, 88)),
        };
        {
            view.update(cx, |d, cx| {
                d.image = Some(PathBuf::from("/home/user/piece/piece.pfi"));
                for l in [
                    t!("write.log_image", path = "/home/user/piece/piece.pfi"),
                    t!("write.log_plan_image", info = plan.image_info),
                    t!("write.log_plan_device", info = plan.device_info),
                    t!("write.log_plan_system", text = system_text(&plan.system)),
                    t!("write.log_plan_pffs", text = pffs_text(&plan.pffs)),
                    t!("write.started"),
                    t!("log.system_compare"),
                    t!(
                        "log.ku_running",
                        start = "0xc02000",
                        end = "0xc27fff",
                        sectors = 38,
                        bytes = 103504
                    ),
                    t!("log.press_a"),
                    t!("log.restarts"),
                ] {
                    d.log(l);
                }
                d.plan = Some(Ok(plan));
                d.working = true;
                d.status = t!("log.wait_a", secs = 4).into();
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
            prompt: Some(t!("write.prompt").into()),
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
        self.status = t!("write.reading").into();
        self.fraction = None;
        self.log(t!("write.log_image", path = image.display()));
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
                        this.log(t!("write.log_plan_image", info = p.image_info));
                        this.log(t!("write.log_plan_device", info = p.device_info));
                        this.log(t!("write.log_plan_system", text = system_text(&p.system)));
                        this.log(t!("write.log_plan_pffs", text = pffs_text(&p.pffs)));
                        this.system = matches!(p.system, Ok(Some(_)));
                        this.pffs = false;
                        this.force_system = false;
                        this.force_pffs = false;
                        this.status = t!("write.choose_parts").into();
                    }
                    Err(e) => {
                        this.log(t!("status.error", error = e));
                        this.status = t!("write.cannot").into();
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
        let mut detail = format!("{}\n", t!("write.confirm_intro"));
        if self.system {
            detail.push_str("\n• ");
            detail.push_str(&if forced.system {
                t!("write.confirm_system_forced")
            } else {
                t!("write.confirm_system")
            });
        }
        if self.pffs {
            detail.push_str("\n• ");
            detail.push_str(&if forced.pffs {
                t!("write.confirm_pffs_forced")
            } else {
                t!("write.confirm_pffs")
            });
        }
        detail.push_str("\n\n");
        detail.push_str(&t!("write.confirm_note"));
        let answer = window.prompt(
            PromptLevel::Warning,
            &t!("write.confirm_title"),
            Some(&detail),
            &[&*t!("button.write"), &*t!("button.cancel")],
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
        self.log(t!("write.started"));
        self.status = t!("write.writing").into();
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
                        this.log(t!("write.log_done", message = report.message));
                        this.status = t!("write.done").into();
                        this.release_editor(Some(Ok(report)), cx);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        this.log(t!("status.error", error = msg));
                        this.status = t!("write.failed").into();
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
            self.log(t!("capture.busy"));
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
        Ok(None) => t!("write.system_same").into(),
        Ok(Some(r)) => t!(
            "write.system_differs",
            start = format!("0x{:06x}", r.start),
            end = format!("0x{:06x}", r.end - 1),
            sectors = (r.end - r.start) as usize / piece_core::SECTOR_SIZE
        )
        .into(),
        Err(e) => t!("write.part_cannot", error = e).into(),
    }
}

fn pffs_text(s: &Result<(usize, usize), String>) -> String {
    match s {
        Ok((0, total)) => t!("write.pffs_same", total = total).into(),
        Ok((differ, total)) => t!("write.pffs_differs", differ = differ, total = total).into(),
        Err(e) => t!("write.part_cannot", error = e).into(),
    }
}

impl Render for WriteImageDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let plan = self.plan.as_ref().and_then(|p| p.as_ref().ok());
        let working = self.working;
        let row = |label: String, value: String| {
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
            .unwrap_or_else(|| t!("write.none").into());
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
                        t!("write.device").into(),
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
                                    .child(t!("write.image").to_string()),
                            )
                            .child(div().flex_1().truncate().child(image_text))
                            .child(
                                Button::new("choose-image")
                                    .label(t!("write.choose_button"))
                                    .small()
                                    .disabled(working)
                                    .on_click(cx.listener(|this, _, _, cx| this.choose_image(cx))),
                            ),
                    )
                    .child(row(
                        String::new(),
                        plan.map(|p| p.image_info.clone()).unwrap_or_default(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        Checkbox::new("part-system")
                            .label(
                                t!(
                                    "write.part_system",
                                    text = plan.map(|p| system_text(&p.system)).unwrap_or_default()
                                )
                                .to_string(),
                            )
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
                                    .label(t!("write.force_system").to_string())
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
                            .label(
                                t!(
                                    "write.part_pffs",
                                    text = plan.map(|p| pffs_text(&p.pffs)).unwrap_or_default()
                                )
                                .to_string(),
                            )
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
                                    .label(t!("write.force_pffs").to_string())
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("write.note").to_string()),
                    ),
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
                            .label(t!("toolbar.close"))
                            .disabled(working)
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("write-start")
                            .label(t!("button.write"))
                            .danger()
                            .disabled(!self.can_write())
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_and_write(window, cx))),
                    ),
            )
    }
}
