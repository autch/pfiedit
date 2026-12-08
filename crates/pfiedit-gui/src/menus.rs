//! The application menus and the actions they dispatch.
//!
//! On macOS the menus appear in the system menu bar; on Windows and Linux each window draws them with
//! `AppMenuBar` (see `app.rs`). The actions are handled by the focused main window.

use gpui_kit::base::GlobalState;
use gpui_kit::*;
use rust_i18n::t;

use crate::i18n::{self, Choice};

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
        RunPcProgram,
        // View → Language.
        LanguageSystem,
        LanguageEnglish,
        LanguageJapanese
    ]
);

fn menus(cx: &App) -> Vec<Menu> {
    let lang = i18n::current(cx);
    let language = |name: SharedString, choice: Choice, action: Box<dyn Action>| MenuItem::Action {
        name,
        action,
        os_action: None,
        checked: lang == choice,
        disabled: false,
    };
    vec![
        Menu::new(t!("menu.file")).items([
            MenuItem::action(t!("menu.open_image"), OpenImage),
            MenuItem::action(t!("menu.new_image"), NewImage),
            MenuItem::action(t!("menu.close"), CloseSource),
            MenuItem::separator(),
            MenuItem::action(t!("menu.new_window"), NewWindow),
            MenuItem::separator(),
            MenuItem::action(
                if cfg!(target_os = "macos") {
                    t!("menu.quit_macos")
                } else {
                    t!("menu.quit")
                },
                Quit,
            ),
        ]),
        Menu::new(t!("menu.pffs")).items([
            MenuItem::action(t!("menu.write_files"), WriteFiles),
            MenuItem::action(t!("menu.write_file_as"), WriteFileAs),
            MenuItem::action(t!("menu.copy_to_pc"), CopyToPc),
            MenuItem::action(t!("menu.rename"), RenameFile),
            MenuItem::action(t!("menu.delete"), DeleteFiles),
            MenuItem::separator(),
            MenuItem::action(t!("menu.information"), ShowInfo),
            MenuItem::action(t!("menu.check"), CheckPffs),
            MenuItem::action(t!("menu.defragment"), DefragPffs),
            MenuItem::action(t!("menu.format"), FormatPffs),
        ]),
        Menu::new(t!("menu.device")).items([
            MenuItem::action(t!("menu.connect"), Connect),
            MenuItem::separator(),
            MenuItem::action(t!("menu.run_program"), RunProgram),
            MenuItem::action(t!("menu.capture_screen"), CaptureScreen),
            MenuItem::separator(),
            MenuItem::action(t!("menu.save_flash"), SaveFlashAsPfi),
            MenuItem::action(t!("menu.write_image"), WriteImageToDevice),
        ]),
        Menu::new(t!("menu.view")).items([
            MenuItem::action(t!("menu.refresh"), Refresh),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new(t!("menu.language")).items([
                language(
                    t!("menu.language_system").into(),
                    Choice::System,
                    Box::new(LanguageSystem),
                ),
                MenuItem::separator(),
                // The names of the languages are in their own language.
                language("English".into(), Choice::English, Box::new(LanguageEnglish)),
                language("日本語".into(), Choice::Japanese, Box::new(LanguageJapanese)),
            ])),
        ]),
        Menu::new(t!("menu.help")).items([MenuItem::action(t!("menu.about"), About)]),
    ]
}

/// Build the menus in the current language, for the system menu bar and for `AppMenuBar`.
pub fn reload(cx: &mut App) {
    // Menu is not Clone: build it twice, once for the system menu bar and once for AppMenuBar.
    let owned = menus(cx).into_iter().map(Menu::owned).collect();
    GlobalState::global_mut(cx).set_app_menus(owned);
    let menus = menus(cx);
    cx.set_menus(menus);
}

/// Register the menus, their key bindings and the application-wide actions.
pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &LanguageSystem, cx| i18n::choose(Choice::System, cx));
    cx.on_action(|_: &LanguageEnglish, cx| i18n::choose(Choice::English, cx));
    cx.on_action(|_: &LanguageJapanese, cx| i18n::choose(Choice::Japanese, cx));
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
    reload(cx);
}
