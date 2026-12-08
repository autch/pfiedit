//! A dialog that asks for a PFFS file name: renaming a file (`pfiedit mv`) and writing a PC file under
//! another name (`pfiedit put --as`). The name is checked while it is typed.

use std::cell::Cell;
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use piece_core::{NameError, suggest_name, validate_name};
use rust_i18n::t;

use crate::app::PfiEditor;

/// What the name is for.
#[derive(Clone)]
pub enum NamePurpose {
    Rename { old: String },
    WriteAs { path: PathBuf },
}

pub struct NameDialog {
    editor: WeakEntity<PfiEditor>,
    purpose: NamePurpose,
    input: Entity<InputState>,
    /// Names of the files on the PFFS.
    existing: Vec<String>,
    /// Submitted: Enter reaches both the field and the dialog, so a second submit must do nothing.
    done: bool,
    _subscription: Subscription,
}

/// What is wrong with the name, or a note about it.
enum Verdict {
    Bad(String),
    Ok(Option<String>),
}

impl NameDialog {
    pub fn open(
        editor: &Entity<PfiEditor>,
        purpose: NamePurpose,
        existing: Vec<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let initial = match &purpose {
            NamePurpose::Rename { old } => old.clone(),
            NamePurpose::WriteAs { path } => {
                let host = path.file_name().unwrap_or_default().to_string_lossy();
                if validate_name(&host).is_ok() {
                    host.into_owned()
                } else {
                    suggest_name(&host).unwrap_or_default()
                }
            }
        };
        // Made each time the dialog is drawn, so that it follows a change of the language.
        let title = {
            let purpose = purpose.clone();
            move || -> String {
                match &purpose {
                    NamePurpose::Rename { old } => t!("name.title_rename", old = old).into(),
                    NamePurpose::WriteAs { path } => t!(
                        "name.title_write_as",
                        host = path.file_name().unwrap_or_default().to_string_lossy()
                    )
                    .into(),
                }
            }
        };
        let view = cx.new(|cx| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(initial));
            let subscription =
                cx.subscribe_in(&input, window, |this: &mut Self, _, ev, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                });
            NameDialog {
                editor: editor.downgrade(),
                purpose,
                input,
                existing,
                done: false,
                _subscription: subscription,
            }
        });
        let input = view.read(cx).input.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            dialog
                .title(title())
                .w(px(440.))
                .when(cfg!(feature = "screenshot"), |d| {
                    d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                })
                // Enter confirms the dialog: only close it when the name is valid.
                .on_ok({
                    let view = view.clone();
                    move |_, window, cx| {
                        view.update(cx, |d, cx| d.submit(window, cx));
                        false
                    }
                })
                .child(view.clone())
        });
    }

    fn name(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    fn verdict(&self, cx: &App) -> Verdict {
        let name = self.name(cx);
        if let Err(e) = validate_name(&name) {
            let why = match e {
                NameError::EmptyBase => t!("name.empty_base"),
                NameError::BaseTooLong => t!("name.base_too_long"),
                NameError::EmptyExt => t!("name.empty_ext"),
                NameError::ExtTooLong => t!("name.ext_too_long"),
                NameError::BadChar => t!("name.bad_char"),
            };
            return Verdict::Bad(t!("name.rule", why = why).into());
        }
        let exists = self.existing.contains(&name);
        match &self.purpose {
            // Unchanged, as when the dialog opens: nothing to complain about yet.
            NamePurpose::Rename { old } if *old == name => Verdict::Bad(String::new()),
            NamePurpose::Rename { .. } if exists => Verdict::Bad(t!("name.exists", name = name).into()),
            NamePurpose::Rename { .. } => Verdict::Ok(None),
            NamePurpose::WriteAs { .. } if exists => {
                Verdict::Ok(Some(t!("name.replaced", name = name).into()))
            }
            NamePurpose::WriteAs { .. } => Verdict::Ok(None),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done || matches!(self.verdict(cx), Verdict::Bad(_)) {
            return;
        }
        self.done = true;
        let name = self.name(cx);
        let purpose = self.purpose.clone();
        window.close_dialog(cx);
        self.editor
            .update(cx, |e, cx| match purpose {
                NamePurpose::Rename { old } => e.rename_file(old, name, cx),
                NamePurpose::WriteAs { path } => e.write_file_as(path, name, cx),
            })
            .ok();
    }
}

impl Render for NameDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let verdict = self.verdict(cx);
        let theme = cx.theme();
        let (message, color, ok) = match &verdict {
            Verdict::Bad(m) => (m.clone(), theme.danger, false),
            Verdict::Ok(Some(m)) => (m.clone(), theme.warning, true),
            Verdict::Ok(None) => (String::new(), theme.muted_foreground, true),
        };
        let action = match self.purpose {
            NamePurpose::Rename { .. } => t!("name.rename"),
            NamePurpose::WriteAs { .. } => t!("button.write"),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(t!("name.label").to_string())
            .child(Input::new(&self.input).id("name-input"))
            .child(div().min_h(px(20.)).text_color(color).child(message))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("name-cancel")
                            .label(t!("button.cancel"))
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("name-ok")
                            .label(action)
                            .primary()
                            .disabled(!ok)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
