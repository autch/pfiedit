//! The application menus and the actions they dispatch.
//!
//! On macOS the menus appear in the system menu bar; on Windows and Linux each window draws them with
//! `AppMenuBar` (see `app.rs`). The actions are handled by the focused main window.

use gpui_kit::base::GlobalState;
use gpui_kit::*;

actions!(
    pfiedit,
    [
        OpenImage,
        NewImage,
        CloseSource,
        NewWindow,
        Quit,
        Refresh,
        Connect,
        WriteImageToDevice,
        SaveFlashAsPfi,
        RunProgram,
        CaptureScreen,
        WriteFiles,
        WriteFileAs,
        CopyToPc,
        RenameFile,
        DeleteFiles,
        ShowInfo,
        CheckPffs,
        DefragPffs,
        FormatPffs,
        About,
        // The menu of a right click in the PC pane.
        OpenPcFolder,
        PcParentFolder,
        WritePcFiles,
        WritePcFileAs,
        RunPcProgram
    ]
);

fn menus() -> Vec<Menu> {
    vec![
        Menu::new("File").items([
            MenuItem::action("Open PFI Image…", OpenImage),
            MenuItem::action("New PFI Image from all.bin…", NewImage),
            MenuItem::action("Close", CloseSource),
            MenuItem::separator(),
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            MenuItem::action("Quit", Quit),
        ]),
        Menu::new("PFFS").items([
            MenuItem::action("Write Files…", WriteFiles),
            MenuItem::action("Write File As…", WriteFileAs),
            MenuItem::action("Copy to PC", CopyToPc),
            MenuItem::action("Rename…", RenameFile),
            MenuItem::action("Delete…", DeleteFiles),
            MenuItem::separator(),
            MenuItem::action("Information…", ShowInfo),
            MenuItem::action("Check…", CheckPffs),
            MenuItem::action("Defragment", DefragPffs),
            MenuItem::action("Format…", FormatPffs),
        ]),
        Menu::new("Device").items([
            MenuItem::action("Connect…", Connect),
            MenuItem::separator(),
            MenuItem::action("Run Program…", RunProgram),
            MenuItem::action("Capture Screen…", CaptureScreen),
            MenuItem::separator(),
            MenuItem::action("Save Flash as PFI Image…", SaveFlashAsPfi),
            MenuItem::action("Write PFI Image to the P/ECE…", WriteImageToDevice),
        ]),
        Menu::new("View").items([MenuItem::action("Refresh", Refresh)]),
        Menu::new("Help").items([MenuItem::action("About pfiedit…", About)]),
    ]
}

/// Register the menus, their key bindings and the application-wide actions.
pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    #[cfg(target_os = "macos")]
    const KEYS: [&str; 4] = ["cmd-o", "cmd-n", "cmd-q", "cmd-i"];
    #[cfg(not(target_os = "macos"))]
    const KEYS: [&str; 4] = ["ctrl-o", "ctrl-n", "ctrl-q", "ctrl-i"];
    cx.bind_keys([
        KeyBinding::new(KEYS[0], OpenImage, None),
        KeyBinding::new(KEYS[1], NewWindow, None),
        KeyBinding::new(KEYS[2], Quit, None),
        KeyBinding::new(KEYS[3], ShowInfo, None),
        KeyBinding::new("f5", Refresh, None),
        // Only while the PFFS pane is active: these keys act on the PFFS selection.
        KeyBinding::new("f2", RenameFile, Some(crate::app::PFFS_PANE_CONTEXT)),
        KeyBinding::new("delete", DeleteFiles, Some(crate::app::PFFS_PANE_CONTEXT)),
    ]);
    // Menu is not Clone: build it twice, once for the system menu bar and once for AppMenuBar.
    GlobalState::global_mut(cx).set_app_menus(menus().into_iter().map(Menu::owned).collect());
    cx.set_menus(menus());
}
