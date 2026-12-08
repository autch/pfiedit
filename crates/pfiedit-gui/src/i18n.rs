//! The language of the GUI: English or Japanese.
//!
//! The texts are in `locales/app.yml` and are looked up with `t!` when a window is drawn, so changing the
//! language redraws every window in the new language at once. The language follows the OS until one is
//! chosen in *View → Language*; the choice is saved in the configuration directory.

use std::path::PathBuf;

use gpui_kit::*;

/// What the user chose in *View → Language*.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Choice {
    /// The language of the OS.
    #[default]
    System,
    English,
    Japanese,
}

impl Choice {
    fn code(self) -> &'static str {
        match self {
            Choice::System => "system",
            Choice::English => "en",
            Choice::Japanese => "ja",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        [Choice::System, Choice::English, Choice::Japanese]
            .into_iter()
            .find(|c| c.code() == code)
    }

    /// The locale this choice stands for.
    fn locale(self) -> &'static str {
        match self {
            Choice::English => "en",
            Choice::Japanese => "ja",
            Choice::System => system_locale(),
        }
    }
}

/// The current choice, kept as a global so that windows can observe changes.
pub struct Language(pub Choice);

impl Global for Language {}

/// "ja" if the OS language is Japanese, otherwise "en".
fn system_locale() -> &'static str {
    match sys_locale::get_locale() {
        Some(l) if l.to_ascii_lowercase().starts_with("ja") => "ja",
        _ => "en",
    }
}

fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("pfiedit").join("language"))
}

fn load() -> Choice {
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| Choice::from_code(s.trim()))
        .unwrap_or_default()
}

fn save(choice: Choice) {
    // Tests and screenshots (`switch-ja`) must not change the settings of the user.
    if cfg!(test) || cfg!(feature = "screenshot") {
        return;
    }
    let Some(path) = settings_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Not being able to save only means the choice is not remembered.
    let _ = std::fs::write(path, choice.code());
}

/// Set the language at startup: the saved choice, or the language of the OS.
pub fn init(cx: &mut App) {
    apply(load(), cx);
}

/// Set the language without saving it (also for tests).
pub fn apply(choice: Choice, cx: &mut App) {
    rust_i18n::set_locale(choice.locale());
    cx.set_global(Language(choice));
}

/// Change the language from the menu: save the choice, rebuild the menus and redraw every window.
pub fn choose(choice: Choice, cx: &mut App) {
    save(choice);
    apply(choice, cx);
    crate::menus::reload(cx);
    cx.refresh_windows();
}

pub fn current(cx: &App) -> Choice {
    cx.try_global::<Language>().map(|l| l.0).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    /// Both languages are there, and a Japanese text takes the values like the English one.
    #[test]
    fn japanese_texts_are_used() {
        assert_eq!(rust_i18n::t!("status.ready", locale = "en"), "Ready");
        assert_eq!(rust_i18n::t!("status.ready", locale = "ja"), "準備完了");
        assert_eq!(
            rust_i18n::t!("count.file_other", locale = "ja", n = 3),
            "3 個のファイル"
        );
    }

    /// Every key used with `t!` in the sources has an English and a Japanese text.
    #[test]
    fn every_key_is_translated() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut missing = Vec::new();
        let mut count = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            // This file holds the scanner itself.
            if path.ends_with("i18n.rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            // `t!(` (not the end of `format!(`) followed by the key, possibly on the next line
            for (at, _) in src.match_indices("t!(") {
                let before = src[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some(rest) = src[at + 3..].trim_start().strip_prefix('"') else {
                    continue;
                };
                let key = &rest[..rest.find('"').unwrap()];
                count += 1;
                for locale in ["en", "ja"] {
                    if crate::_rust_i18n_try_translate(locale, key).is_none() {
                        missing.push(format!("{}: {locale}.{key}", path.display()));
                    }
                }
            }
        }
        assert!(count > 100, "only {count} keys found");
        assert!(
            missing.is_empty(),
            "missing translations:\n{}",
            missing.join("\n")
        );
    }
}
