//! The main window: a PC folder on the left, the PFFS of a PFI image or a device on the right.
//!
//! Files are moved between the panes by drag and drop (also from the OS file manager into the PFFS pane),
//! or with the toolbar buttons.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{AppMenuBar, ContextMenuExt as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use piece_core::{MAX_DIR, Problem, Severity, sector_count};
use piece_usb::DeviceEntry;
use rust_i18n::t;

use crate::backend::{self, FileRow, PcEntry, Report, Shared, Snapshot, Source};
use crate::capture_dialog::CaptureDialog;
use crate::menus::{
    About, CaptureScreen, CheckPffs, CloseSource, Connect, CopyToPc, DefragPffs, DeleteFiles, FormatPffs,
    NewImage, NewWindow, OpenImage, OpenPcFolder, PcParentFolder, Refresh, RenameFile, RunPcProgram,
    RunProgram, SaveFlashAsPfi, ShowInfo, WriteFileAs, WriteFiles, WriteImageToDevice, WritePcFileAs,
    WritePcFiles,
};
use crate::name_dialog::{NameDialog, NamePurpose};
use crate::write_dialog::WriteImageDialog;

/// PFFS files being dragged (by name).
#[derive(Clone)]
pub struct DraggedPffsFiles(pub Vec<String>);

/// PC files being dragged from the PC pane.
#[derive(Clone)]
pub struct DraggedPcFiles(pub Vec<PathBuf>);

/// What is shown under the pointer while dragging.
struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().accent)
            .text_color(cx.theme().accent_foreground)
            .text_sm()
            .child(self.0.clone())
    }
}

/// Initial state, e.g. from the command line.
#[derive(Default, Clone)]
pub struct StartOptions {
    pub image: Option<PathBuf>,
    pub dir: Option<PathBuf>,
    /// An updater to use instead of the bundled ku when writing the system area of a PFI image.
    pub ku: Option<PathBuf>,
}

pub struct PfiEditor {
    shared: Shared,
    snapshot: Option<Snapshot>,
    selected: BTreeSet<usize>,
    pc_dir: PathBuf,
    pc_entries: Vec<PcEntry>,
    pc_selected: BTreeSet<usize>,
    status: SharedString,
    busy: bool,
    pc_scroll: UniformListScrollHandle,
    pffs_scroll: UniformListScrollHandle,
    ku: Option<PathBuf>,
    /// Progress reported by the running background operation, shown in the status bar.
    live_status: Arc<Mutex<Option<String>>>,
    focus: FocusHandle,
    /// Keyboard focus of each pane: keys like Delete and F2 act on the active pane only.
    pc_focus: FocusHandle,
    pffs_focus: FocusHandle,
    active: Pane,
    /// The menu bar drawn in the window (Windows and Linux; macOS shows the menus in the system menu bar).
    menu_bar: Option<Entity<AppMenuBar>>,
}

/// One of the two panes of the window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Pc,
    Pffs,
}

/// Key context of the PFFS pane (for its key bindings in `menus.rs`).
pub const PFFS_PANE_CONTEXT: &str = "PffsPane";
const PC_PANE_CONTEXT: &str = "PcPane";

/// How many file names a confirmation lists before "… and N more".
const MAX_LISTED: usize = 20;

const ROW_HEIGHT: f32 = 48.;
/// Tall enough for the 32x32 icon of a .pex at its own size.
const PC_ROW_HEIGHT: f32 = 36.;

impl PfiEditor {
    pub fn new(opts: StartOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pc_dir = opts
            .dir
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut this = PfiEditor {
            shared: Arc::new(Mutex::new(None)),
            snapshot: None,
            selected: BTreeSet::new(),
            pc_dir: PathBuf::new(),
            pc_entries: Vec::new(),
            pc_selected: BTreeSet::new(),
            status: t!("status.start").into(),
            busy: false,
            pc_scroll: UniformListScrollHandle::new(),
            pffs_scroll: UniformListScrollHandle::new(),
            ku: opts.ku.clone(),
            live_status: Arc::new(Mutex::new(None)),
            focus: cx.focus_handle(),
            pc_focus: cx.focus_handle(),
            pffs_focus: cx.focus_handle(),
            active: Pane::Pffs,
            menu_bar: (!cfg!(target_os = "macos")).then(|| AppMenuBar::new(cx)),
        };
        window.focus(&this.pffs_focus, cx);
        // A new language: rebuild the menu bar of the window; everything else is drawn again anyway.
        cx.observe_global::<crate::i18n::Language>(|this, cx| {
            if let Some(bar) = &this.menu_bar {
                bar.update(cx, |bar, cx| bar.reload(cx));
            }
            if !this.busy {
                this.status = t!("status.ready").into();
            }
            cx.notify();
        })
        .detach();
        this.set_pc_dir(pc_dir);
        if let Some(path) = opts.image {
            // Opening an image is fast, so it is done synchronously at startup.
            match Source::open_image(&path) {
                Ok(mut src) => {
                    this.snapshot = Some(backend::snapshot(&mut src));
                    *this.shared.lock().unwrap() = Some(src);
                    this.status = t!("status.opened", path = path.display()).into();
                }
                Err(e) => this.status = format!("{e:#}").into(),
            }
        }
        this
    }

    #[cfg(feature = "screenshot")]
    pub fn pc_entry_count(&self) -> usize {
        self.pc_entries.len()
    }

    #[cfg(all(test, feature = "screenshot"))]
    pub fn pc_dir(&self) -> PathBuf {
        self.pc_dir.clone()
    }

    /// Open the capture dialog as the menu does, but also without a device (it then reports the error).
    #[cfg(all(test, feature = "screenshot"))]
    pub fn open_capture_dialog_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        CaptureDialog::open(&cx.entity(), self.shared.clone(), self.pc_dir.clone(), window, cx);
    }

    #[cfg(all(test, feature = "screenshot"))]
    pub fn pretend_device_for_test(&mut self) {
        if let Some(s) = &mut self.snapshot {
            s.is_device = true;
        }
    }

    #[cfg(all(test, feature = "screenshot"))]
    pub fn is_open(&self) -> bool {
        self.snapshot.is_some()
    }

    #[cfg(all(test, feature = "screenshot"))]
    pub fn status_text(&self) -> String {
        self.status.to_string()
    }

    fn set_pc_dir(&mut self, dir: PathBuf) {
        match backend::list_dir(&dir) {
            Ok(entries) => {
                if dir != self.pc_dir {
                    self.pc_scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                self.pc_entries = entries;
                self.pc_dir = dir;
                self.pc_selected.clear();
            }
            Err(e) => self.status = format!("{e:#}").into(),
        }
    }

    fn refresh_pc(&mut self) {
        let dir = self.pc_dir.clone();
        self.set_pc_dir(dir);
    }

    /// Run a blocking operation on the open source in the background, then refresh the listing.
    fn run<F>(&mut self, label: &str, cx: &mut Context<Self>, op: F)
    where
        F: FnOnce(&mut Option<Source>) -> anyhow::Result<Option<Report>> + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = format!("{label}…").into();
        cx.notify();
        let shared = self.shared.clone();
        // Show progress messages of the operation while it runs.
        let live = self.live_status.clone();
        *live.lock().unwrap() = None;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let msg = live.lock().unwrap().take();
                let running = this
                    .update(cx, |this, cx| {
                        if let Some(msg) = msg
                            && this.busy
                        {
                            this.status = msg.into();
                            cx.notify();
                        }
                        this.busy
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
        let task = cx.background_executor().spawn(async move {
            let mut guard = shared.lock().unwrap();
            let result = op(&mut guard);
            let snap = guard.as_mut().map(backend::snapshot);
            (result, snap)
        });
        cx.spawn(async move |this, cx| {
            let (result, snap) = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                let is_device = snap.as_ref().is_some_and(|s| s.is_device);
                this.status = match result {
                    Ok(Some(report)) => report.status_line(is_device).into(),
                    Ok(None) => t!("status.ready").into(),
                    Err(e) => t!("status.error", error = format!("{e:#}")).into(),
                };
                this.snapshot = snap;
                this.selected.clear();
                this.refresh_pc();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Run a blocking read-only operation in the background and hand its result to `show` on the UI thread.
    fn query<T, F, S>(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>, op: F, show: S)
    where
        T: Send + 'static,
        F: FnOnce(&mut Source) -> anyhow::Result<T> + Send + 'static,
        S: FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = format!("{label}…").into();
        cx.notify();
        let shared = self.shared.clone();
        let task = cx.background_executor().spawn(async move {
            let mut guard = shared.lock().unwrap();
            match guard.as_mut() {
                Some(src) => op(src),
                None => Err(anyhow::anyhow!(t!("error.nothing_open"))),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(value) => {
                        this.status = t!("status.ready").into();
                        show(this, value, window, cx);
                    }
                    Err(e) => this.status = t!("status.error", error = format!("{e:#}")).into(),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the PFFS can be changed now, or why not (shown in the status bar).
    fn can_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let why = match &self.snapshot {
            _ if self.busy => Some(t!("status.wait")),
            None => Some(t!("status.open_first")),
            Some(s) if s.pffs_error.is_some() => Some(t!("status.no_pffs")),
            Some(_) => None,
        };
        let ok = why.is_none();
        if let Some(why) = why {
            self.status = why.into();
            cx.notify();
        }
        ok
    }

    fn open_image(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("prompt.open_image").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| {
                this.run(&t!("busy.opening"), cx, move |slot| {
                    *slot = Some(Source::open_image(&path)?);
                    Ok(None)
                })
            })
            .ok();
        })
        .detach();
    }

    /// Connect to a P/ECE. With several connected, ask which one; those open in other windows are left out.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let list = match backend::devices() {
            Ok(list) => list,
            Err(e) => {
                self.status = t!("status.error", error = format!("{e:#}")).into();
                cx.notify();
                return;
            }
        };
        let mine = self.snapshot.as_ref().and_then(|s| s.location.clone());
        let mut available: Vec<DeviceEntry> = Vec::new();
        let mut elsewhere = Vec::new();
        for d in list {
            let loc = d.entry.location();
            if d.in_use && Some(&loc) != mine.as_ref() {
                elsewhere.push(loc);
            } else {
                available.push(d.entry);
            }
        }
        match available.len() {
            0 => {
                self.status = if elsewhere.is_empty() {
                    t!("status.no_device").into()
                } else {
                    t!("status.all_devices_open").into()
                };
                cx.notify();
            }
            1 => self.connect_to(available.remove(0), cx),
            _ => {
                let labels: Vec<String> = available
                    .iter()
                    .map(|d| format!("USB {}", d.location()))
                    .collect();
                let cancel = t!("button.cancel");
                let mut buttons: Vec<&str> = labels.iter().map(String::as_str).collect();
                buttons.push(&cancel);
                let mut detail = t!("connect.detail").to_string();
                if !elsewhere.is_empty() {
                    detail.push_str(&t!("connect.elsewhere", list = elsewhere.join(", ")));
                }
                let answer = window.prompt(
                    PromptLevel::Info,
                    &t!("connect.which", n = available.len()),
                    Some(&detail),
                    &buttons,
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    let Ok(ix) = answer.await else { return };
                    if ix >= available.len() {
                        return;
                    }
                    let entry = available.swap_remove(ix);
                    this.update(cx, |this, cx| this.connect_to(entry, cx)).ok();
                })
                .detach();
            }
        }
    }

    fn connect_to(&mut self, entry: DeviceEntry, cx: &mut Context<Self>) {
        let label = t!("busy.connecting", location = entry.location());
        self.run(&label, cx, move |slot| {
            *slot = None; // release a previous connection first
            *slot = Some(Source::connect(&entry)?);
            Ok(None)
        });
    }

    /// Open the "Write PFI Image to the P/ECE" dialog.
    fn open_write_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.snapshot.as_ref().is_some_and(|s| s.is_device) {
            self.status = t!("status.connect_first").into();
            cx.notify();
            return;
        }
        if self.busy {
            return;
        }
        WriteImageDialog::open(&cx.entity(), self.shared.clone(), self.ku.clone(), window, cx);
    }

    /// Open the write dialog with a made-up plan, for screenshots.
    #[cfg(feature = "screenshot")]
    pub fn open_sample_write_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        WriteImageDialog::open_sample(&cx.entity(), window, cx);
    }

    /// Look as while the device is busy, for screenshots of the busy overlay.
    #[cfg(feature = "screenshot")]
    pub fn show_sample_busy(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.snapshot {
            s.is_device = true;
        }
        self.busy = true;
        self.status = t!("busy.reading_flash_progress", done = 384, total = 2048).into();
        cx.notify();
    }

    /// Open the capture dialog with a made-up screen, for screenshots.
    #[cfg(feature = "screenshot")]
    pub fn open_sample_capture_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        CaptureDialog::open_sample(&cx.entity(), window, cx);
    }

    /// Mark the source as used by a dialog, so that the main window does not start operations meanwhile.
    pub(crate) fn begin_external(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy {
            return false;
        }
        self.busy = true;
        self.status = t!("status.in_dialog").into();
        cx.notify();
        true
    }

    /// The dialog is done with the source and changed nothing: the listing need not be read again.
    pub(crate) fn end_external_quietly(&mut self, cx: &mut Context<Self>) {
        self.busy = false;
        self.status = t!("status.ready").into();
        cx.notify();
    }

    /// Whether a device is connected and free, or why not (shown in the status bar).
    fn device_ready(&mut self, cx: &mut Context<Self>) -> bool {
        let why = match &self.snapshot {
            _ if self.busy => Some(t!("status.wait")),
            Some(s) if s.is_device => None,
            _ => Some(t!("status.connect_first_menu")),
        };
        let ok = why.is_none();
        if let Some(why) = why {
            self.status = why.into();
            cx.notify();
        }
        ok
    }

    /// Read the whole flash of the device into a PFI image chosen by the user.
    fn save_flash_as_pfi(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.device_ready(cx) {
            return;
        }
        self.status = t!("status.choose_save_image").into();
        cx.notify();
        let dir = self.pc_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let chosen = prompt_save_path(&this, cx, dir, "piece.pfi").await;
            let Ok(Some(path)) = this.update(cx, |this, cx| this.chosen_path(chosen, cx)) else {
                return;
            };
            this.update(cx, |this, cx| {
                let live = this.live_status.clone();
                this.run(&t!("busy.reading_flash"), cx, move |slot| {
                    backend::rip(slot, &path, |done, total| {
                        *live.lock().unwrap() = Some(
                            t!(
                                "busy.reading_flash_progress",
                                done = done / 1024,
                                total = total / 1024
                            )
                            .into(),
                        );
                    })
                    .map(Some)
                })
            })
            .ok();
        })
        .detach();
    }

    /// The answer of a "Save" file dialog. A cancel or a failure of the dialog is shown in the status bar,
    /// so that the command does not seem to do nothing.
    pub(crate) fn chosen_path(&mut self, answer: SaveAnswer, cx: &mut Context<Self>) -> Option<PathBuf> {
        let (path, status) = describe_save_answer(answer);
        if let Some(status) = status {
            self.status = status.into();
            cx.notify();
        }
        path
    }

    /// Choose a program (.srf or ELF) and run it on the device.
    fn run_program_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.device_ready(cx) {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("prompt.run").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| this.run_program(path, cx)).ok();
        })
        .detach();
    }

    fn run_program(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.device_ready(cx) {
            return;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.run(&t!("busy.transferring", name = name), cx, move |slot| {
            backend::run_program(slot, &path, true).map(Some)
        });
    }

    /// Run the program selected in the PC pane.
    fn run_selected_pc_program(&mut self, cx: &mut Context<Self>) {
        let files = self.selected_pc_files();
        match files.as_slice() {
            [path] if backend::is_program(path) => self.run_program(path.clone(), cx),
            _ => {
                self.status = t!("status.select_program").into();
                cx.notify();
            }
        }
    }

    fn capture_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.device_ready(cx) {
            return;
        }
        CaptureDialog::open(&cx.entity(), self.shared.clone(), self.pc_dir.clone(), window, cx);
    }

    /// Create a PFI image from all.bin: choose the file, the flash size and where to save the image.
    fn new_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("prompt.choose_all_bin").into()),
        });
        let dir = self.pc_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(all_bin) = paths.into_iter().next() else {
                return;
            };
            let Ok(answer) = this.update_in(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Info,
                    &t!("new_image.title"),
                    Some(&t!("new_image.detail")),
                    &["512 KiB", "2 MiB", &*t!("button.cancel")],
                    cx,
                )
            }) else {
                return;
            };
            let size = match answer.await {
                Ok(0) => piece_core::FlashSize::K512,
                Ok(1) => piece_core::FlashSize::M2,
                _ => return,
            };
            let chosen = prompt_save_path(&this, cx, dir, "piece.pfi").await;
            let Ok(Some(out)) = this.update(cx, |this, cx| this.chosen_path(chosen, cx)) else {
                return;
            };
            this.update(cx, |this, cx| {
                this.run(&t!("busy.creating_image"), cx, move |slot| {
                    let mut message = backend::make_pfi(&all_bin, size, &out)?;
                    // Open it, unless the window already shows something.
                    if slot.is_none() {
                        *slot = Some(Source::open_image(&out)?);
                    } else {
                        message.push_str(&t!("new_image.open_it"));
                    }
                    Ok(Some(Report {
                        message,
                        wear: Default::default(),
                    }))
                })
            })
            .ok();
        })
        .detach();
    }

    /// The dialog is done with the source: show its result and read the listing again.
    pub(crate) fn end_external(&mut self, result: Option<Result<Report, String>>, cx: &mut Context<Self>) {
        self.busy = false;
        self.run(&t!("busy.reading"), cx, move |_| match result {
            Some(Ok(report)) => Ok(Some(report)),
            Some(Err(e)) => Err(anyhow::anyhow!(e)),
            None => Ok(None),
        });
    }

    fn show_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            dialog
                .title(format!("pfiedit {}", env!("CARGO_PKG_VERSION")))
                .w(px(560.))
                .when(cfg!(feature = "screenshot"), |d| {
                    d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .text_sm()
                        .child(t!("about.what").to_string())
                        .child("Copyright (c) 2026 Autch")
                        .child(t!("about.license").to_string())
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child(
                                    "AQUAPLUS Co., Ltd. is not responsible for any problem this software causes to \
                                     your P/ECE or PC. Do not contact AQUAPLUS about this software.",
                                ),
                        )
                        .child(div().text_color(muted).child(
                            "株式会社アクアプラスは、このソフトウェアが P/ECE や PC に引き起こすいかなる不具合にも責任を負いません。\
                             このソフトウェアについてアクアプラスに問い合わせないでください。",
                        )),
                )
        });
    }

    /// Another window, e.g. for a second P/ECE.
    fn new_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        let start = StartOptions {
            image: None,
            dir: Some(self.pc_dir.clone()),
            ku: self.ku.clone(),
        };
        if let Err(e) = gpui_kit::open_window(
            crate::screen_window_options(Some(window), cx),
            cx,
            move |window, cx| cx.new(|cx| PfiEditor::new(start, window, cx)),
        ) {
            self.status = t!("status.error", error = format!("{e:#}")).into();
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.run(&t!("busy.closing"), cx, |slot| {
            *slot = None;
            Ok(None)
        });
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.run(&t!("busy.reading"), cx, |_| Ok(None));
    }

    /// Write PC files, folders (the files in them) and file sets. A folder can hold many files, so its files
    /// are counted and the user is asked first.
    fn write_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let pc = match backend::collect_pc_files(&paths) {
            Ok(pc) => pc,
            Err(e) => {
                self.status = t!("status.error", error = format!("{e:#}")).into();
                cx.notify();
                return;
            }
        };
        if pc.files.is_empty() {
            self.status = if pc.folders.is_empty() {
                t!("status.no_files").into()
            } else {
                t!("status.no_files_in", folders = pc.folders.join(", ")).into()
            };
            cx.notify();
            return;
        }
        if pc.folders.is_empty() {
            self.write_pc_files(pc, cx);
            return;
        }
        let mut names: Vec<String> = pc
            .files
            .iter()
            .take(MAX_LISTED)
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
            .collect();
        if pc.files.len() > MAX_LISTED {
            names.push(t!("list.and_more", n = pc.files.len() - MAX_LISTED).into());
        }
        let detail = t!(
            "write_folder.detail",
            folders = pc.folders.join(", "),
            names = names.join(", ")
        );
        let answer = window.prompt(
            PromptLevel::Info,
            &t!("write_folder.title", files = count(pc.files.len(), Unit::File)),
            Some(&detail),
            &[&*t!("button.write"), &*t!("button.cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| this.write_pc_files(pc, cx)).ok();
        })
        .detach();
    }

    fn write_pc_files(&mut self, pc: backend::PcFiles, cx: &mut Context<Self>) {
        self.run(&t!("busy.writing"), cx, move |slot| {
            let src = slot
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
            backend::write_files(src, &pc).map(Some)
        });
    }

    fn write_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("prompt.write").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update_in(cx, |this, window, cx| this.write_paths(paths, window, cx))
                .ok();
        })
        .detach();
    }

    fn extract_names(&mut self, names: Vec<String>, dir: PathBuf, cx: &mut Context<Self>) {
        if names.is_empty() {
            return;
        }
        self.run(&t!("busy.copying"), cx, move |slot| {
            let src = slot
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
            backend::extract(src, &names, &dir).map(Some)
        });
    }

    fn selected_names(&self) -> Vec<String> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        self.selected
            .iter()
            .filter_map(|&i| snap.files.get(i).map(|f| f.name.clone()))
            .collect()
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let names = self.selected_names();
        if names.is_empty() {
            self.status = t!("status.select_delete").into();
            cx.notify();
            return;
        }
        let detail = names.join(", ");
        let answer = window.prompt(
            PromptLevel::Warning,
            &t!("delete.title", files = count(names.len(), Unit::File)),
            Some(&detail),
            &[&*t!("button.delete"), &*t!("button.cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| {
                this.run(&t!("busy.deleting"), cx, move |slot| {
                    let src = slot
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
                    backend::delete(src, &names).map(Some)
                })
            })
            .ok();
        })
        .detach();
    }

    fn copy_selected_to_pc(&mut self, cx: &mut Context<Self>) {
        let names = self.selected_names();
        if names.is_empty() {
            self.status = t!("status.select_copy").into();
            cx.notify();
            return;
        }
        let dir = self.pc_dir.clone();
        self.extract_names(names, dir, cx);
    }

    /// Ask for a new name of the selected file.
    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let names = self.selected_names();
        let [old] = names.as_slice() else {
            self.status = t!("status.select_rename").into();
            cx.notify();
            return;
        };
        let purpose = NamePurpose::Rename { old: old.clone() };
        NameDialog::open(&cx.entity(), purpose, self.pffs_names(), window, cx);
    }

    pub(crate) fn rename_file(&mut self, old: String, new: String, cx: &mut Context<Self>) {
        self.run(&t!("busy.renaming"), cx, move |slot| {
            let src = slot
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
            backend::rename(src, &old, &new).map(Some)
        });
    }

    /// Choose a PC file, then ask for the name to write it under.
    fn write_as_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("prompt.write_as").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.open_write_as(path, window, cx))
                .ok();
        })
        .detach();
    }

    /// Ask for the PFFS name to write a PC file under.
    fn open_write_as(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.pffs_names();
        NameDialog::open(&cx.entity(), NamePurpose::WriteAs { path }, existing, window, cx);
    }

    /// The files (not folders) selected in the PC pane.
    fn selected_pc_files(&self) -> Vec<PathBuf> {
        self.pc_selected
            .iter()
            .filter_map(|&i| self.pc_entries.get(i))
            .filter(|e| !e.is_dir)
            .map(|e| e.path.clone())
            .collect()
    }

    /// Write the files and folders selected in the PC pane.
    fn write_selected_pc_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let paths: Vec<PathBuf> = self
            .pc_selected
            .iter()
            .filter_map(|&i| self.pc_entries.get(i))
            .map(|e| e.path.clone())
            .collect();
        if paths.is_empty() {
            self.status = t!("status.select_pc_write").into();
            cx.notify();
            return;
        }
        self.write_paths(paths, window, cx);
    }

    fn write_selected_pc_file_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        let paths = self.selected_pc_files();
        let [path] = paths.as_slice() else {
            self.status = t!("status.select_pc_write_as").into();
            cx.notify();
            return;
        };
        self.open_write_as(path.clone(), window, cx);
    }

    /// Open the folder selected in the PC pane.
    fn open_selected_pc_folder(&mut self, cx: &mut Context<Self>) {
        let dirs: Vec<PathBuf> = self
            .pc_selected
            .iter()
            .filter_map(|&i| self.pc_entries.get(i))
            .filter(|e| e.is_dir)
            .map(|e| e.path.clone())
            .collect();
        if let [dir] = dirs.as_slice() {
            self.set_pc_dir(dir.clone());
            cx.notify();
        }
    }

    /// A folder dropped from the OS file manager onto the PC pane is opened there. Anything else is refused:
    /// files are written by dropping them onto the PFFS pane.
    fn drop_on_pc_pane(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        self.activate(Pane::Pc, window, cx);
        match paths {
            [dir] if dir.is_dir() => self.set_pc_dir(dir.clone()),
            [_] => self.status = t!("status.drop_folder_only").into(),
            _ => self.status = t!("status.drop_one_folder").into(),
        }
        cx.notify();
    }

    fn pc_parent_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.pc_dir.parent().map(Path::to_path_buf) {
            self.set_pc_dir(p);
            cx.notify();
        }
    }

    pub(crate) fn write_file_as(&mut self, path: PathBuf, name: String, cx: &mut Context<Self>) {
        self.run(&t!("busy.writing"), cx, move |slot| {
            let src = slot
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
            backend::write_file_as(src, &path, &name).map(Some)
        });
    }

    fn pffs_names(&self) -> Vec<String> {
        self.snapshot
            .as_ref()
            .map(|s| s.files.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default()
    }

    /// SYSTEMINFO and the PFFS usage of what is open.
    fn show_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.snapshot.clone() else {
            self.status = t!("status.open_first").into();
            cx.notify();
            return;
        };
        let mut rows: Vec<(String, String)> = Vec::new();
        match (&s.path, &s.location) {
            (Some(p), _) => {
                // A path has no spaces to wrap at: show the folder and the name on lines of their own.
                let dir = p.parent().map(|d| d.display().to_string()).unwrap_or_default();
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                rows.push((
                    t!("info.image").into(),
                    t!("info.image_value", name = name, dir = dir).into(),
                ))
            }
            (None, Some(l)) => rows.push((t!("info.location").into(), l.clone())),
            _ => {}
        }
        rows.push((
            t!("info.flash").into(),
            format!("{} KiB", s.sysinfo.flash_size() / 1024),
        ));
        let mut sysinfo = s.sysinfo.to_string();
        if s.sysinfo.is_emergency_kernel() {
            sysinfo.push('\n');
            sysinfo.push_str(&t!("info.emergency"));
        }
        let pffs = match &s.pffs_error {
            Some(e) => e.clone(),
            None => {
                let bytes: u64 = s.files.iter().map(|f| f.size as u64).sum();
                t!(
                    "info.pffs_value",
                    files = count(s.files.len(), Unit::File),
                    size = format_size(bytes),
                    free = s.free_sectors,
                    capacity = s.capacity_sectors,
                    kib = s.free_sectors * 4,
                    entries = s.free_entries,
                    max_entries = MAX_DIR
                )
                .into()
            }
        };
        let title = s.description();
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let row = |label: &str, value: String| {
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .text_color(muted)
                            .child(label.to_string()),
                    )
                    .child(div().flex_1().min_w_0().child(value))
            };
            dialog
                .title(title.clone())
                .w(px(640.))
                .when(cfg!(feature = "screenshot"), |d| {
                    d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                })
                .child(
                    div()
                        .id("info-dialog")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_sm()
                        .children(rows.iter().map(|(l, v)| row(l, v.clone())))
                        .child(row("SYSTEMINFO", sysinfo.clone()))
                        .child(row("PFFS", pffs.clone())),
                )
        });
    }

    /// Check the consistency of the PFFS and show what was found.
    fn check_pffs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        self.query(
            &t!("busy.checking"),
            window,
            cx,
            backend::check,
            |this, problems, window, cx| {
                let count = |s| problems.iter().filter(|p| p.severity == s).count();
                let found: Vec<String> = [
                    (count(Severity::Error), Unit::Error),
                    (count(Severity::Warning), Unit::Warning),
                    (count(Severity::Notice), Unit::Notice),
                ]
                .into_iter()
                .filter(|&(n, _)| n > 0)
                .map(|(n, unit)| self::count(n, unit))
                .collect();
                this.status = if found.is_empty() {
                    t!("check.status_none").into()
                } else {
                    t!("check.status", found = found.join(&t!("list.separator"))).into()
                };
                show_problems(problems, window, cx);
            },
        );
    }

    /// Defragment the PFFS of a PFI image. A device is refused with what to do instead.
    fn defrag_pffs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit(cx) {
            return;
        }
        if self.snapshot.as_ref().is_some_and(|s| s.is_device) {
            let answer = window.prompt(
                PromptLevel::Info,
                &t!("defrag.device_title"),
                Some(&t!("defrag.device_detail")),
                &[&*t!("button.ok")],
                cx,
            );
            cx.spawn(async move |_, _| {
                let _ = answer.await;
            })
            .detach();
            return;
        }
        self.run(&t!("busy.defragmenting"), cx, |slot| {
            let src = slot
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
            backend::defrag(src).map(Some)
        });
    }

    /// Format the PFFS after asking.
    fn format_pffs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.snapshot else {
            self.status = t!("status.open_first").into();
            cx.notify();
            return;
        };
        if self.busy {
            return;
        }
        if s.sysinfo.is_emergency_kernel() {
            self.status = t!("status.format_emergency").into();
            cx.notify();
            return;
        }
        let detail = if s.pffs_error.is_some() {
            t!("format.detail_unreadable", source = s.description())
        } else {
            t!(
                "format.detail",
                files = count(s.files.len(), Unit::File),
                source = s.description()
            )
        };
        let answer = window.prompt(
            PromptLevel::Critical,
            &t!("format.title"),
            Some(&detail),
            &[&*t!("button.format"), &*t!("button.cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| {
                this.run(&t!("busy.formatting"), cx, |slot| {
                    let src = slot
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!(t!("error.nothing_open")))?;
                    backend::format(src).map(Some)
                })
            })
            .ok();
        })
        .detach();
    }

    /// Update a selection set for a click on row `ix`.
    fn click_select(set: &mut BTreeSet<usize>, ix: usize, modifiers: Modifiers, cx: &App) {
        if modifiers.secondary(cx) {
            if !set.remove(&ix) {
                set.insert(ix);
            }
        } else if modifiers.shift
            && let Some(&anchor) = set.iter().next()
        {
            let (a, b) = if anchor <= ix { (anchor, ix) } else { (ix, anchor) };
            set.clear();
            set.extend(a..=b);
        } else {
            set.clear();
            set.insert(ix);
        }
    }

    /// Make a pane active: it gets the keyboard focus and its selection is highlighted.
    fn activate(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match pane {
            Pane::Pc => &self.pc_focus,
            Pane::Pffs => &self.pffs_focus,
        };
        window.focus(handle, cx);
        if self.active != pane {
            self.active = pane;
            cx.notify();
        }
    }

    /// The header of a pane, underlined in the accent color while the pane is active.
    fn pane_header(&self, pane: Pane, cx: &App) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .px_2()
            .h(px(32.))
            .bg(theme.list_head)
            .border_b_2()
            .border_color(if self.active == pane {
                theme.primary
            } else {
                theme.border
            })
    }

    /// Background of a selected row: strong in the active pane, faint in the other one.
    fn selection_bg(&self, pane: Pane, cx: &App) -> Hsla {
        if self.active == pane {
            cx.theme().list_active
        } else {
            cx.theme().list_hover
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.snapshot.is_some();
        let has_pffs = self.snapshot.as_ref().is_some_and(|s| s.pffs_error.is_none());
        let busy = self.busy;
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("open")
                    .icon(Icon::new(IconName::FolderOpen))
                    .label(t!("toolbar.open"))
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.open_image(cx))),
            )
            .child(
                Button::new("connect")
                    .icon(Icon::new(IconName::Usb))
                    .label(t!("toolbar.connect"))
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .child(
                Button::new("close")
                    .label(t!("toolbar.close"))
                    .small()
                    .disabled(busy || !open)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(div().w_4())
            .child(
                Button::new("write")
                    .icon(Icon::new(IconName::ArrowRight))
                    .label(t!("toolbar.write"))
                    .small()
                    .disabled(busy || !has_pffs)
                    .on_click(cx.listener(|this, _, window, cx| this.write_dialog(window, cx))),
            )
            .child(
                Button::new("extract")
                    .icon(Icon::new(IconName::ArrowLeft))
                    .label(t!("toolbar.copy_to_pc"))
                    .small()
                    .disabled(busy || self.selected.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let names = this.selected_names();
                        let dir = this.pc_dir.clone();
                        this.extract_names(names, dir, cx)
                    })),
            )
            .child(
                Button::new("delete")
                    .icon(Icon::new(IconName::Trash))
                    .label(t!("toolbar.delete"))
                    .small()
                    .disabled(busy || self.selected.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.delete_selected(window, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("new-window")
                    .icon(Icon::new(IconName::Plus))
                    .small()
                    .tooltip(t!("toolbar.new_window"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_window(window, cx))),
            )
            .child(
                Button::new("refresh")
                    .icon(Icon::new(IconName::RefreshCw))
                    .small()
                    .tooltip(t!("toolbar.refresh"))
                    .disabled(busy || !open)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    /// A button whose menu has the home and special folders, then the drives or mounted volumes, to move the
    /// PC pane there. On Windows it is also the way to another drive: going up stops at the root of a drive.
    fn places_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let current = self.pc_dir.clone();
        // On Windows the button shows the drive the pane is on, e.g. "C:". A UNC path has a prefix too long
        // for a button.
        #[cfg(windows)]
        let (icon, label) = (
            IconName::HardDrive,
            match current.components().next() {
                Some(std::path::Component::Prefix(p))
                    if matches!(
                        p.kind(),
                        std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                    ) =>
                {
                    p.as_os_str()
                        .to_string_lossy()
                        .trim_start_matches(r"\\?\")
                        .to_string()
                }
                _ => t!("places.button").to_string(),
            },
        );
        #[cfg(not(windows))]
        let (icon, label) = (IconName::FolderOpen, t!("places.button").to_string());
        // An item that opens `dir` in the pane.
        let item = move |label: String, dir: PathBuf, checked: bool| {
            let this = this.clone();
            PopupMenuItem::new(label)
                .checked(checked)
                .on_click(move |_, _, cx| {
                    let dir = dir.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.set_pc_dir(dir);
                        cx.notify();
                    });
                })
        };
        Button::new("pc-places")
            .icon(Icon::new(icon))
            .label(label)
            .dropdown_caret(true)
            .xsmall()
            .tooltip(if cfg!(windows) {
                t!("places.tooltip_windows")
            } else {
                t!("places.tooltip")
            })
            .dropdown_menu(move |mut menu, _, _| {
                // Listed when the menu opens, so that a drive plugged in since is there.
                for (label, dir) in backend::special_folders() {
                    let checked = current == dir;
                    menu = menu.item(item(label, dir, checked));
                }
                let volumes = backend::volumes();
                if !volumes.is_empty() {
                    menu = menu.separator();
                }
                for (label, root) in volumes {
                    let checked = current.starts_with(&root);
                    menu = menu.item(item(label, root, checked));
                }
                menu
            })
    }

    fn pc_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let parent = self.pc_dir.parent().map(Path::to_path_buf);
        div()
            .id("pc-pane")
            .track_focus(&self.pc_focus)
            .key_context(PC_PANE_CONTEXT)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.activate(Pane::Pc, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.activate(Pane::Pc, window, cx)),
            )
            .flex()
            .flex_col()
            .w(relative(0.4))
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .child(
                self.pane_header(Pane::Pc, cx)
                    .gap_1()
                    .child(
                        Button::new("pc-up")
                            .icon(Icon::new(IconName::ArrowUp))
                            .xsmall()
                            .tooltip(t!("pc.parent_tooltip"))
                            .disabled(parent.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = parent.clone() {
                                    this.set_pc_dir(p);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(self.places_button(cx))
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .child(self.pc_dir.display().to_string()),
                    ),
            )
            .child(
                div()
                    .id("pc-drop")
                    .test_support()
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .drag_over::<DraggedPffsFiles>(|s, _, _, cx| s.bg(cx.theme().drop_target))
                    .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().drop_target))
                    .on_drop(cx.listener(|this, files: &DraggedPffsFiles, _, cx| {
                        let dir = this.pc_dir.clone();
                        this.extract_names(files.0.clone(), dir, cx);
                    }))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.drop_on_pc_pane(paths.paths(), window, cx)
                    }))
                    .child(
                        uniform_list(
                            "pc-list",
                            self.pc_entries.len() + usize::from(self.pc_dir.parent().is_some()),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                // The ".." row, when there is a parent folder, comes before the entries.
                                let up = usize::from(this.pc_dir.parent().is_some());
                                range
                                    .map(|ix| match ix.checked_sub(up) {
                                        Some(ix) => this.pc_row(ix, cx),
                                        None => this.pc_parent_row(cx),
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.pc_scroll)
                        .h_full(),
                    )
                    .child(Scrollbar::vertical(&self.pc_scroll).mode(ScrollbarMode::Always)),
            )
    }

    /// The ".." row at the top of the PC pane: double-clicking it goes up to the parent folder. It is not an
    /// entry, so it can be neither selected nor dragged.
    fn pc_parent_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let focus = self.pc_focus.clone();
        div()
            .id("pc-parent-row")
            .test_support()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .pr_4()
            .h(px(PC_ROW_HEIGHT))
            .text_sm()
            .hover(|s| s.bg(theme.list_hover))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::FolderUp).small()),
            )
            .child(div().flex_1().child(".."))
            .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    this.pc_parent_folder(cx);
                } else {
                    this.pc_selected.clear();
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.activate(Pane::Pc, window, cx);
                    this.pc_selected.clear();
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _, _| {
                menu.action_context(focus.clone())
                    .menu(t!("pc.menu_parent"), Box::new(PcParentFolder))
                    .menu(t!("menu.refresh"), Box::new(Refresh))
            })
            .into_any_element()
    }

    fn pc_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let entry = &self.pc_entries[ix];
        let selection_bg = self.selection_bg(Pane::Pc, cx);
        let theme = cx.theme();
        let selected = self.pc_selected.contains(&ix);
        // Folders can be dragged too: their files are written after a confirmation.
        let dragged: Vec<PathBuf> = if selected {
            self.pc_selected
                .iter()
                .filter_map(|&i| self.pc_entries.get(i))
                .map(|e| e.path.clone())
                .collect()
        } else {
            vec![entry.path.clone()]
        };
        let label: SharedString = if dragged.len() == 1 {
            entry.name.clone().into()
        } else {
            t!("drag.items", n = dragged.len()).into()
        };
        let is_dir = entry.is_dir;
        let path = entry.path.clone();
        let mut row = div()
            .id(("pc-row", ix))
            .test_support()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .pr_4() // room for the overlay scrollbar
            .h(px(PC_ROW_HEIGHT))
            .text_sm()
            .when(selected, |d| d.bg(selection_bg))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
            .child(match &entry.icon_bmp {
                Some(bmp) => img(Arc::new(Image::from_bytes(ImageFormat::Bmp, bmp.to_vec())))
                    .size(px(32.))
                    .flex_none()
                    .into_any_element(),
                None => div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if is_dir {
                            IconName::Folder
                        } else {
                            file_icon(&entry.name.to_lowercase())
                        })
                        .small(),
                    )
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().flex_none().child(entry.name.clone()))
                    // The title of a .pex, as on the PFFS side.
                    .when_some(entry.title.clone(), |d, t| {
                        d.child(div().truncate().text_color(theme.muted_foreground).child(t))
                    }),
            )
            .child(div().text_color(theme.muted_foreground).child(if is_dir {
                String::new()
            } else {
                format_size(entry.size)
            }))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if is_dir && ev.click_count() >= 2 {
                    this.set_pc_dir(path.clone());
                } else {
                    Self::click_select(&mut this.pc_selected, ix, ev.modifiers(), cx);
                }
                cx.notify();
            }))
            // A right click outside the selection selects that row first.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    // The context menu takes the event, so the pane does not see it: activate it here.
                    this.activate(Pane::Pc, window, cx);
                    if !this.pc_selected.contains(&ix) {
                        this.pc_selected.clear();
                        this.pc_selected.insert(ix);
                        cx.notify();
                    }
                }),
            );
        if !dragged.is_empty() {
            row = row.on_drag(DraggedPcFiles(dragged), move |_, _, _, cx| {
                cx.new(|_| DragPreview(label.clone()))
            });
        }
        // What the menu offers depends on the selection the right click makes (this row, or the selection
        // it belongs to).
        let (files, dirs) = if selected {
            let picked = self.pc_selected.iter().filter_map(|&i| self.pc_entries.get(i));
            let dirs = picked.clone().filter(|e| e.is_dir).count();
            (self.pc_selected.len() - dirs, dirs)
        } else {
            (usize::from(!is_dir), usize::from(is_dir))
        };
        let can_write = self.snapshot.as_ref().is_some_and(|s| s.pffs_error.is_none()) && !self.busy;
        let has_parent = self.pc_dir.parent().is_some();
        // Running needs a device and exactly one program: the row clicked, or the one selected program.
        let can_run = self.snapshot.as_ref().is_some_and(|s| s.is_device)
            && !self.busy
            && files == 1
            && dirs == 0
            && (if selected {
                self.selected_pc_files().iter().all(|p| backend::is_program(p))
            } else {
                backend::is_program(&entry.path)
            });
        let focus = self.pc_focus.clone();
        row.context_menu(move |menu, _, _| {
            menu.action_context(focus.clone())
                .menu_with_disabled(
                    t!("pc.menu_open"),
                    Box::new(OpenPcFolder),
                    !(dirs == 1 && files == 0),
                )
                .menu_with_disabled(
                    t!("pc.menu_write"),
                    Box::new(WritePcFiles),
                    !can_write || files + dirs == 0,
                )
                .menu_with_disabled(
                    t!("pc.menu_write_as"),
                    Box::new(WritePcFileAs),
                    !can_write || files != 1 || dirs != 0,
                )
                .menu_with_disabled(t!("pc.menu_run"), Box::new(RunPcProgram), !can_run)
                .separator()
                .menu_with_disabled(t!("pc.menu_parent"), Box::new(PcParentFolder), !has_parent)
                .menu(t!("menu.refresh"), Box::new(Refresh))
        })
        .into_any_element()
    }

    fn pffs_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = match &self.snapshot {
            None => t!("pffs.nothing_open").to_string(),
            Some(s) => t!(
                "pffs.header",
                source = s.description(),
                bios = piece_core::SystemInfo::version_string(s.sysinfo.bios_ver),
                kib = s.sysinfo.flash_size() / 1024
            )
            .to_string(),
        };
        let body: AnyElement = match &self.snapshot {
            None => placeholder(&t!("pffs.placeholder"), cx),
            Some(Snapshot {
                pffs_error: Some(e), ..
            }) => placeholder(e, cx),
            Some(s) => uniform_list(
                "pffs-list",
                s.files.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|ix| this.pffs_row(ix, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.pffs_scroll)
            .h_full()
            .into_any_element(),
        };
        let has_list = self.snapshot.as_ref().is_some_and(|s| s.pffs_error.is_none());
        div()
            .id("pffs-pane")
            .relative()
            .track_focus(&self.pffs_focus)
            .key_context(PFFS_PANE_CONTEXT)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.activate(Pane::Pffs, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.activate(Pane::Pffs, window, cx)),
            )
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .child(
                self.pane_header(Pane::Pffs, cx)
                    .gap_2()
                    .child(Icon::new(IconName::HardDrive).small())
                    .child(div().text_sm().child(header)),
            )
            .child(
                div()
                    .id("pffs-drop")
                    .test_support()
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().drop_target))
                    .drag_over::<DraggedPcFiles>(|s, _, _, cx| s.bg(cx.theme().drop_target))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.write_paths(paths.paths().to_vec(), window, cx)
                    }))
                    .on_drop(cx.listener(|this, files: &DraggedPcFiles, window, cx| {
                        this.write_paths(files.0.clone(), window, cx)
                    }))
                    .child(body)
                    .when(has_list, |d| {
                        d.child(Scrollbar::vertical(&self.pffs_scroll).mode(ScrollbarMode::Always))
                    }),
            )
            .when(self.device_busy(), |d| d.child(self.busy_overlay(cx)))
    }

    /// Whether the device is being accessed (or connected to): the PFFS pane is covered meanwhile. Work on a
    /// PFI image is quick, so it does not cover the pane.
    fn device_busy(&self) -> bool {
        self.busy && !self.snapshot.as_ref().is_some_and(|s| !s.is_device)
    }

    /// Covers the PFFS pane while the device is busy: dims it, shows a spinner and what is going on, and takes
    /// the pointer so that nothing in the pane can be clicked or dropped onto.
    fn busy_overlay(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("pffs-busy")
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(theme.background.opacity(0.6))
            // The message sits on a card, so that the dimmed list does not show through the text.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .max_w(relative(0.8))
                    .px_6()
                    .py_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .shadow_lg()
                    .child(Spinner::new().large().color(theme.primary))
                    .child(div().text_sm().text_center().child(self.status.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("pffs.busy_note").to_string()),
                    ),
            )
    }

    fn pffs_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(snap) = &self.snapshot else {
            return div().into_any_element();
        };
        let file: &FileRow = &snap.files[ix];
        let selection_bg = self.selection_bg(Pane::Pffs, cx);
        let theme = cx.theme();
        let selected = self.selected.contains(&ix);
        let names = if selected {
            self.selected_names()
        } else {
            vec![file.name.clone()]
        };
        let label: SharedString = if names.len() == 1 {
            names[0].clone().into()
        } else {
            t!("drag.files", n = names.len()).into()
        };
        let names_count = names.len();
        let icon: AnyElement = match &file.icon_bmp {
            Some(bmp) => img(Arc::new(Image::from_bytes(ImageFormat::Bmp, bmp.to_vec())))
                .size(px(32.))
                .into_any_element(),
            None => div()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(file_icon(&file.name)))
                .into_any_element(),
        };
        div()
            .id(("pffs-row", ix))
            .test_support()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .pl_2()
            .pr_4() // room for the overlay scrollbar
            .h(px(ROW_HEIGHT))
            .when(selected, |d| d.bg(selection_bg))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .child(file.title.clone().unwrap_or_else(|| file.name.clone())),
                    )
                    .when(file.title.is_some(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(file.name.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_color(theme.muted_foreground)
                    .child(div().text_sm().child(format_size(file.size as u64)))
                    .child(
                        div()
                            .text_xs()
                            .child(count(sector_count(file.size as usize), Unit::Sector)),
                    ),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                Self::click_select(&mut this.selected, ix, ev.modifiers(), cx);
                cx.notify();
            }))
            // A right click on a row outside the selection selects that row, like file managers do.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    // The context menu takes the event, so the pane does not see it: activate it here.
                    this.activate(Pane::Pffs, window, cx);
                    if !this.selected.contains(&ix) {
                        this.selected.clear();
                        this.selected.insert(ix);
                        cx.notify();
                    }
                }),
            )
            .on_drag(DraggedPffsFiles(names), move |_, _, _, cx| {
                cx.new(|_| DragPreview(label.clone()))
            })
            .external_drag_payload({
                let shared = self.shared.clone();
                move |files: &DraggedPffsFiles, _, _| external_payload(&shared, &files.0)
            })
            .context_menu({
                let focus = self.pffs_focus.clone();
                let single = names_count == 1;
                move |menu, _, _| {
                    menu.action_context(focus.clone())
                        .menu(t!("menu.copy_to_pc"), Box::new(CopyToPc))
                        .menu_with_disabled(t!("menu.rename"), Box::new(RenameFile), !single)
                        .menu(t!("menu.delete"), Box::new(DeleteFiles))
                        .separator()
                        .menu(t!("menu.information"), Box::new(ShowInfo))
                }
            })
            .into_any_element()
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // Files take whole 4 KiB sectors and one directory entry each, so both are shown: a file can fail to
        // fit although the free bytes would suffice.
        let limit_color = |free: usize| {
            if free == 0 {
                theme.danger
            } else {
                theme.muted_foreground
            }
        };
        let usage = self
            .snapshot
            .as_ref()
            .filter(|s| s.capacity_sectors > 0)
            .map(|s| {
                let used = s.capacity_sectors - s.free_sectors;
                (
                    used as f32 * 100. / s.capacity_sectors as f32,
                    div()
                        .id("sector-usage")
                        .text_color(limit_color(s.free_sectors))
                        .child(
                            t!(
                                "usage.sectors",
                                free = s.free_sectors,
                                capacity = s.capacity_sectors,
                                kib = s.free_sectors * 4
                            )
                            .to_string(),
                        ),
                    div()
                        .id("entry-usage")
                        .text_color(limit_color(s.free_entries))
                        .child(t!("usage.entries", free = s.free_entries, max = MAX_DIR).to_string()),
                )
            });
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .h(px(28.))
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(self.status.clone()),
            )
            .when_some(usage, |d, (percent, sectors, entries)| {
                d.child(div().w(px(120.)).child(Progress::new("usage").value(percent)))
                    .child(sectors)
                    .child(entries)
            })
    }
}

impl Render for PfiEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.snapshot {
            Some(s) => format!("pfiedit — {}", s.description()),
            None => "pfiedit".into(),
        };
        window.set_window_title(&title);
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &OpenImage, _, cx| this.open_image(cx)))
            .on_action(cx.listener(|this, _: &CloseSource, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &NewWindow, window, cx| this.new_window(window, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &Connect, window, cx| this.connect(window, cx)))
            .on_action(
                cx.listener(|this, _: &WriteImageToDevice, window, cx| this.open_write_dialog(window, cx)),
            )
            .on_action(cx.listener(|this, _: &WriteFiles, window, cx| {
                if this.can_edit(cx) {
                    this.write_dialog(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &WriteFileAs, window, cx| this.write_as_dialog(window, cx)))
            .on_action(cx.listener(|this, _: &CopyToPc, _, cx| this.copy_selected_to_pc(cx)))
            .on_action(cx.listener(|this, _: &RenameFile, window, cx| this.rename_selected(window, cx)))
            .on_action(cx.listener(|this, _: &DeleteFiles, window, cx| this.delete_selected(window, cx)))
            .on_action(cx.listener(|this, _: &ShowInfo, window, cx| this.show_info(window, cx)))
            .on_action(cx.listener(|this, _: &CheckPffs, window, cx| this.check_pffs(window, cx)))
            .on_action(cx.listener(|this, _: &DefragPffs, window, cx| this.defrag_pffs(window, cx)))
            .on_action(cx.listener(|this, _: &FormatPffs, window, cx| this.format_pffs(window, cx)))
            .on_action(cx.listener(|this, _: &About, window, cx| this.show_about(window, cx)))
            .on_action(cx.listener(|this, _: &NewImage, window, cx| this.new_image(window, cx)))
            .on_action(cx.listener(|this, _: &SaveFlashAsPfi, window, cx| this.save_flash_as_pfi(window, cx)))
            .on_action(cx.listener(|this, _: &RunProgram, _, cx| this.run_program_dialog(cx)))
            .on_action(cx.listener(|this, _: &RunPcProgram, _, cx| this.run_selected_pc_program(cx)))
            .on_action(cx.listener(|this, _: &CaptureScreen, window, cx| this.capture_screen(window, cx)))
            .on_action(cx.listener(|this, _: &OpenPcFolder, _, cx| this.open_selected_pc_folder(cx)))
            .on_action(cx.listener(|this, _: &PcParentFolder, _, cx| this.pc_parent_folder(cx)))
            .on_action(
                cx.listener(|this, _: &WritePcFiles, window, cx| this.write_selected_pc_files(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &WritePcFileAs, window, cx| this.write_selected_pc_file_as(window, cx)),
            )
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when_some(self.menu_bar.clone(), |d, bar| {
                d.child(div().border_b_1().border_color(cx.theme().border).child(bar))
            })
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.pc_pane(cx))
                    .child(self.pffs_pane(cx)),
            )
            .child(self.status_bar(cx))
    }
}

/// When PFFS files are dragged out of the window, copy them into a temporary directory and hand those
/// paths to the platform, so that they can be dropped into the OS file manager. Returns `None` (no
/// outbound drag) while another operation holds the source.
fn external_payload(shared: &Shared, names: &[String]) -> Option<ExternalDragPayload> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut guard = shared.try_lock().ok()?;
    let src = guard.as_mut()?;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pfiedit-drag-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    backend::extract(src, names, &dir).ok()?;
    Some(ExternalDragPayload::Files(FileDragPaths::new(
        names.iter().map(|n| (dir.join(n), false)),
    )))
}

fn placeholder(text: &str, cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_8()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
        .into_any_element()
}

fn format_size(n: u64) -> String {
    if n < 10 * 1024 {
        format!("{n} B")
    } else if n < 10 * 1024 * 1024 {
        format!("{} KiB", n.div_ceil(1024))
    } else {
        format!("{} MiB", n.div_ceil(1024 * 1024))
    }
}

/// Icon for a PFFS file without its own icon, by extension (the same groups as PFXA).
fn file_icon(name: &str) -> IconName {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "pex" => IconName::Gamepad2,
        "fpk" | "par" | "pva" => IconName::Archive,
        "ppd" | "ppg" | "ppx" | "gsm" => IconName::AudioLines,
        "pmd" | "mod" | "xm" | "s3m" => IconName::Music,
        "pid" | "pgd" | "psp" => IconName::Image,
        "pfs" => IconName::ListChecks,
        _ => IconName::File,
    }
}

/// What is counted, for [`count`].
#[derive(Clone, Copy)]
pub(crate) enum Unit {
    File,
    Sector,
    Error,
    Warning,
    Notice,
}

/// "1 file", "3 files" and so on, in the current language (English has a singular, Japanese does not).
pub(crate) fn count(n: usize, unit: Unit) -> String {
    let one = n == 1;
    match unit {
        Unit::File if one => t!("count.file_one"),
        Unit::File => t!("count.file_other", n = n),
        Unit::Sector if one => t!("count.sector_one"),
        Unit::Sector => t!("count.sector_other", n = n),
        Unit::Error if one => t!("count.error_one"),
        Unit::Error => t!("count.error_other", n = n),
        Unit::Warning if one => t!("count.warning_one"),
        Unit::Warning => t!("count.warning_other", n = n),
        Unit::Notice if one => t!("count.notice_one"),
        Unit::Notice => t!("count.notice_other", n = n),
    }
    .into()
}

/// The result of a PFFS check.
fn show_problems(problems: Vec<Problem>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme();
        let body: AnyElement = if problems.is_empty() {
            div().child(t!("check.none").to_string()).into_any_element()
        } else {
            div()
                .id("check-problems")
                .flex()
                .flex_col()
                .gap_1()
                .max_h(px(320.))
                .overflow_y_scroll()
                .font_family("monospace")
                .text_xs()
                .children(problems.iter().map(|p| {
                    div()
                        .text_color(match p.severity {
                            Severity::Error => theme.danger,
                            Severity::Warning => theme.warning,
                            Severity::Notice => theme.muted_foreground,
                        })
                        .child(p.to_string())
                }))
                .into_any_element()
        };
        let mut notes = Vec::new();
        if problems.iter().any(Problem::is_error) {
            notes.push(t!("check.note_errors"));
        } else if problems.iter().any(|p| p.severity == Severity::Warning) {
            notes.push(t!("check.note_warnings"));
        }
        if problems.iter().any(|p| p.severity == Severity::Notice) {
            notes.push(t!("check.note_notices"));
        }
        let note = notes.join(" ");
        dialog
            .title(t!("check.title"))
            .w(px(600.))
            .when(cfg!(feature = "screenshot"), |d| {
                d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_sm()
                    .child(body)
                    .when(!note.is_empty(), |d| {
                        d.child(div().text_color(theme.muted_foreground).child(note))
                    }),
            )
    });
}

/// The answer of a "Save" file dialog: the path chosen (`None` when cancelled), or what to show when the
/// dialog failed (empty when the window has gone and nothing is to be shown).
pub(crate) type SaveAnswer = Result<Option<PathBuf>, String>;

/// Ask where to save a file, starting in `dir`.
///
/// On Windows the dialog fails with E_INVALIDARG (0x80070057) for some folders, e.g. on a network drive
/// mapped to a letter (`X:\\src` of a Samba share): gpui canonicalizes the folder into a UNC path that the
/// shell does not accept. The folder is only a starting point, so the dialog is then opened again without it.
pub(crate) async fn prompt_save_path<T: 'static>(
    entity: &WeakEntity<T>,
    cx: &mut impl AppContext,
    dir: PathBuf,
    name: &str,
) -> SaveAnswer {
    let mut first_error = None;
    for dir in [dir, PathBuf::new()] {
        let Ok(answer) = entity.update(cx, |_, cx| cx.prompt_for_new_path(&dir, Some(name))) else {
            return Err(String::new());
        };
        match answer.await {
            Ok(Ok(path)) => return Ok(path),
            Ok(Err(e)) if first_error.is_none() => first_error = Some(format!("{e:#}")),
            Ok(Err(e)) => return Err(t!("status.file_dialog_failed", error = format!("{e:#}")).into()),
            Err(_) => return Err(t!("status.file_dialog_closed").into()),
        }
    }
    Err(t!(
        "status.file_dialog_failed",
        error = first_error.unwrap_or_default()
    )
    .into())
}

/// The path chosen in a "Save" file dialog, or what to show when there is none.
pub(crate) fn describe_save_answer(answer: SaveAnswer) -> (Option<PathBuf>, Option<String>) {
    match answer {
        Ok(Some(path)) => (Some(path), None),
        Ok(None) => (None, Some(t!("status.cancelled").into())),
        Err(e) if e.is_empty() => (None, None),
        Err(e) => (None, Some(e)),
    }
}
