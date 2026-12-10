//! The window that lists every key and mouse action of the window, opened by F1 or the button at the
//! right end of the top bar.

use egui::{Grid, Key, Ui};

use crate::app::ChanApp;
use crate::i18n::ZH;

/// What a key does: the keys, the words that name them and what they do.
pub struct KeyHelp {
    /// The keys the entry stands for
    pub keys: &'static [Key],
    /// How the entry names them
    pub name: &'static str,
    /// What they do
    pub what: &'static str,
}

/// The keys the window and the trading App's forms and chart take.
pub const KEYS: [KeyHelp; 8] = [
    KeyHelp {
        keys: &[Key::L, Key::S],
        name: ZH.help_key_side,
        what: ZH.help_what_side,
    },
    KeyHelp {
        keys: &[Key::Space],
        name: ZH.help_key_space,
        what: ZH.help_what_space,
    },
    KeyHelp {
        keys: &[Key::F1],
        name: ZH.help_key_f1,
        what: ZH.help_what_f1,
    },
    KeyHelp {
        keys: &[Key::ArrowLeft, Key::ArrowRight],
        name: ZH.help_key_arrows,
        what: ZH.help_what_arrows,
    },
    KeyHelp {
        keys: &[Key::PageUp, Key::PageDown],
        name: ZH.help_key_paging,
        what: ZH.help_what_paging,
    },
    KeyHelp {
        keys: &[Key::ArrowUp, Key::ArrowDown],
        name: ZH.help_key_updown,
        what: ZH.help_what_updown,
    },
    KeyHelp {
        keys: &[Key::Delete],
        name: ZH.help_key_delete,
        what: ZH.help_what_delete,
    },
    KeyHelp {
        keys: &[Key::Z],
        name: ZH.help_key_undo,
        what: ZH.help_what_undo,
    },
];

/// The mouse actions: how they are named and what they do.
pub const MOUSE: [(&str, &str); 9] = [
    (ZH.help_mouse_wheel, ZH.help_what_wheel),
    (ZH.help_mouse_drag, ZH.help_what_drag),
    (ZH.help_mouse_double, ZH.help_what_double),
    (ZH.help_mouse_right, ZH.help_what_right),
    (ZH.help_mouse_right2, ZH.help_what_right2),
    (ZH.help_mouse_draw, ZH.help_what_draw),
    (ZH.help_mouse_object, ZH.help_what_object),
    (ZH.help_mouse_qty, ZH.help_what_qty),
    (ZH.help_mouse_tab, ZH.help_what_tab),
];

/// What the controls of an explanation do: how they are named and what they do. Esc is here and not
/// among the keys because it is not a key of its own: it ends the explanation only when it has nothing
/// else to close.
pub const EXPLAIN: [(&str, &str); 4] = [
    (ZH.help_mouse_bubble, ZH.help_what_bubble),
    (ZH.help_mouse_bubble_words, ZH.help_what_bubble_words),
    (ZH.help_mouse_replay, ZH.help_what_replay),
    (ZH.help_key_esc, ZH.help_what_esc),
];

/// Opens or closes the window when F1 is pressed.
pub fn take_key(app: &mut ChanApp, ctx: &egui::Context) {
    if ctx.input(|i| i.key_pressed(Key::F1)) {
        app.help_open = !app.help_open;
    }
}

fn rows(ui: &mut Ui, id: &str, rows: impl Iterator<Item = (&'static str, &'static str)>) {
    Grid::new(id)
        .num_columns(2)
        .striped(true)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            for (name, what) in rows {
                ui.label(egui::RichText::new(name).strong());
                ui.label(crate::i18n::named(what));
                ui.end_row();
            }
        });
}

/// Draws the window while it is open.
pub fn window(app: &mut ChanApp, ctx: &egui::Context) {
    if !app.help_open {
        return;
    }
    let mut open = true;
    egui::Window::new(ZH.help_title)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(ZH.help_keys).strong());
            rows(ui, "kc_help_keys", KEYS.iter().map(|k| (k.name, k.what)));
            ui.add_space(6.0);
            ui.label(egui::RichText::new(ZH.help_mouse).strong());
            rows(ui, "kc_help_mouse", MOUSE.iter().copied());
            ui.add_space(6.0);
            ui.label(egui::RichText::new(ZH.help_explain).strong());
            rows(ui, "kc_help_explain", EXPLAIN.iter().copied());
            ui.add_space(6.0);
            if ui.button(ZH.help_close).clicked() {
                app.help_open = false;
            }
        });
    if !open {
        app.help_open = false;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The keys of `Key::Name` in `source` outside of tests.
    fn keys_in(source: &str) -> BTreeSet<String> {
        let code = source.split("#[cfg(test)]").next().unwrap_or(source);
        let mut found = BTreeSet::new();
        for (at, _) in code.match_indices("Key::") {
            let before = code[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let name: String = code[at + 5..].chars().take_while(|c| c.is_alphanumeric()).collect();
            if !name.is_empty() {
                found.insert(name);
            }
        }
        found
    }

    #[test]
    fn the_help_window_names_the_controls_of_the_bubble_and_the_work_of_escape() {
        let (_, words) = EXPLAIN[1];
        for control in [
            ZH.explain_prev,
            ZH.explain_pause,
            ZH.explain_resume,
            ZH.explain_next,
            ZH.explain_end,
        ] {
            assert!(words.contains(control), "{control} is not in {words}");
        }
        // Esc ends the explanation after what else it can close: the code says so, and the line
        // says it too.
        let app = include_str!("../app.rs");
        let code = app.split("#[cfg(test)]").next().unwrap_or(app);
        let at = code.find("Key::Escape").expect("the app takes Escape");
        assert!(code[at..].contains("explain_stage::stop"), "Esc ends an explanation");
        assert!(EXPLAIN
            .iter()
            .any(|(name, what)| *name == "Esc" && what.contains("结束讲解")));
        // The click on the bubble, and the menu of the replay button, are the code's too.
        let bubble = include_str!("explain_bubble.rs");
        assert!(bubble.contains("Act::Next") && bubble.contains("response.clicked()"));
        let chat = include_str!("chat_panel.rs");
        for item in ["ZH.explain_again", "ZH.explain_shorter", "ZH.explain_longer"] {
            assert!(chat.contains(item), "{item}");
        }
        assert!(EXPLAIN[2].1.contains("再问 AI"));
        for (name, what) in EXPLAIN {
            assert!(!name.is_empty() && !what.is_empty());
        }
    }

    #[test]
    fn the_help_window_lists_every_key_the_app_handles() {
        // The keys the sources of the window and of the trading App's forms and chart take; Enter
        // and Escape belong to text fields and dialogs and need no line.
        let sources = [
            include_str!("../app.rs"),
            include_str!("messages.rs"),
            include_str!("../../../kunlun-trading-app/src/app.rs"),
            include_str!("../../../kunlun-trading-app/src/ui/chart.rs"),
            include_str!("../../../kunlun-trading-app/src/ui/order_form.rs"),
        ];
        let mut handled: BTreeSet<String> = sources.iter().flat_map(|s| keys_in(s)).collect();
        for field_key in ["Enter", "Escape", "Tab"] {
            handled.remove(field_key);
        }
        // F1 is taken by this window's own `take_key`.
        handled.insert("F1".to_string());
        let listed: BTreeSet<String> = KEYS
            .iter()
            .flat_map(|k| k.keys.iter().map(|key| format!("{key:?}")))
            .collect();
        assert_eq!(
            listed, handled,
            "every key of the code is in the help window and the other way round"
        );
        // The hard-coded list the window is meant to show.
        let expected: BTreeSet<String> = [
            "L",
            "S",
            "Space",
            "F1",
            "ArrowLeft",
            "ArrowRight",
            "PageUp",
            "PageDown",
            "ArrowUp",
            "ArrowDown",
            "Delete",
            "Z",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(listed, expected);
        for k in &KEYS {
            assert!(!k.name.is_empty() && !k.what.is_empty());
        }
    }
}
