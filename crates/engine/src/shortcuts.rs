//! Keyboard shortcuts (Phase 5, `docs/specs/raccourcis.md`): a key, with or without Ctrl,
//! Shift and Alt, and a call of the compat API (function, input, value, duration). The engine
//! keeps the project's own shortcuts (« local ») and checks them; the window keeps the global
//! ones, matches the keys and runs the calls (the compat API turns them into commands).

use serde::{Deserialize, Serialize};

use crate::command::InputKey;

/// Shortcuts of a project, at most (one list; several per key are allowed).
pub const MAX_SHORTCUTS: usize = 500;

/// Longest key name, function name or value, in characters.
pub const MAX_SHORTCUT_TEXT: usize = 200;

/// A key and the call it makes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shortcut {
    /// The key, by its name in the window toolkit (« A », « Space », « F1 », « 1 »…).
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    /// The compat function (`api-compat.md`), as the API names it: « Cut », « Fade »…
    pub function: String,
    /// The input it names, if the function takes one.
    #[serde(default)]
    pub input: Option<ShortcutInput>,
    /// Its `Value`, as the API takes it.
    #[serde(default)]
    pub value: Option<String>,
    /// Its `Duration` (transitions), in milliseconds.
    #[serde(default)]
    pub duration_ms: Option<u32>,
    /// Its `SelectedName` (titles: the field, « Nom »; or the clock), the « Champ » of the
    /// editor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    /// A button of the web controller's « Raccourcis » page (Phase 8C); then the key may be
    /// empty (a button only).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web: bool,
    /// The button's title (empty: the function's name).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The button's colour, `#RRGGBB` (empty: the page's).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colour: String,
    /// The button shows the thumbnail of the shortcut's input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thumbnail: bool,
}

/// How a shortcut names its input: the input itself (its key: renumbering does not change
/// it), or whatever input has that number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutInput {
    Key(InputKey),
    Number(u32),
}

impl Shortcut {
    /// Whether the shortcut is well formed (the function itself is checked when it runs).
    pub fn is_valid(&self) -> bool {
        let text = |t: &str| {
            let chars = t.chars().count();
            chars > 0 && chars <= MAX_SHORTCUT_TEXT
        };
        let colour = |c: &str| {
            c.is_empty()
                || (c.len() == 7
                    && c.starts_with('#')
                    && c.chars().skip(1).all(|h| h.is_ascii_hexdigit()))
        };
        (text(&self.key) || (self.web && self.key.is_empty()))
            && text(&self.function)
            && self.title.chars().count() <= MAX_SHORTCUT_TEXT
            && colour(&self.colour)
            && self.function.chars().all(|c| c.is_ascii_alphanumeric())
            && self
                .value
                .as_deref()
                .is_none_or(|v| v.chars().count() <= MAX_SHORTCUT_TEXT)
            && self
                .selected
                .as_deref()
                .is_none_or(|v| v.chars().count() <= MAX_SHORTCUT_TEXT)
            && !matches!(self.input, Some(ShortcutInput::Number(0)))
    }

    /// Whether `other` is pressed with the same key and modifiers.
    pub fn same_keys(&self, other: &Shortcut) -> bool {
        // A button of the web controller alone has no key.
        !self.key.is_empty()
            && self.key == other.key
            && self.ctrl == other.ctrl
            && self.shift == other.shift
            && self.alt == other.alt
    }

    /// The keys as the operator reads them: « Ctrl+Maj+F1 ».
    pub fn keys_label(&self) -> String {
        let mut label = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.shift, "Maj+"),
            (self.alt, "Alt+"),
        ] {
            if on {
                label.push_str(name);
            }
        }
        label.push_str(match self.key.as_str() {
            "Space" => "Espace",
            "Enter" => "Entrée",
            "Escape" => "Échap",
            "Backspace" => "Retour arrière",
            "Delete" => "Suppr",
            "Insert" => "Inser",
            "ArrowUp" => "Haut",
            "ArrowDown" => "Bas",
            "ArrowLeft" => "Gauche",
            "ArrowRight" => "Droite",
            "PageUp" => "Page préc.",
            "PageDown" => "Page suiv.",
            "Home" => "Début",
            "End" => "Fin",
            "Tab" => "Tab",
            other => other,
        });
        label
    }
}

/// VMA's shortcuts before they could be changed (Phase 1), the global ones of a first start:
/// 1–9 → Preview of that input number, Space → Cut, Enter → transition 1.
pub fn default_shortcuts() -> Vec<Shortcut> {
    let call = |key: &str, function: &str, input: Option<ShortcutInput>| Shortcut {
        key: key.to_owned(),
        ctrl: false,
        shift: false,
        alt: false,
        function: function.to_owned(),
        input,
        value: None,
        duration_ms: None,
        selected: None,
        ..Default::default()
    };
    let mut shortcuts: Vec<Shortcut> = (1..=9u32)
        .map(|n| {
            call(
                &n.to_string(),
                "PreviewInput",
                Some(ShortcutInput::Number(n)),
            )
        })
        .collect();
    shortcuts.push(call("Space", "Cut", None));
    shortcuts.push(call("Enter", "Transition1", None));
    shortcuts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_checked_and_labelled() {
        let defaults = default_shortcuts();
        assert_eq!(defaults.len(), 11);
        assert!(defaults.iter().all(Shortcut::is_valid));
        let mut s = defaults[9].clone();
        assert_eq!(s.keys_label(), "Espace");
        s.ctrl = true;
        s.shift = true;
        assert_eq!(s.keys_label(), "Ctrl+Maj+Espace");
        assert!(!s.same_keys(&defaults[9]));
        s.function = "Cut&Input=2".into();
        assert!(!s.is_valid(), "a function name only");
        s.function = "Cut".into();
        s.input = Some(ShortcutInput::Number(0));
        assert!(!s.is_valid(), "inputs number from 1");
        s.input = None;
        s.key = String::new();
        assert!(!s.is_valid());
    }

    #[test]
    fn shortcuts_read_back() {
        let s = Shortcut {
            input: Some(ShortcutInput::Key(InputKey::from_u128(7))),
            value: Some("50".into()),
            ..default_shortcuts()[0].clone()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Shortcut>(&json).unwrap(), s);
        let short: Shortcut =
            serde_json::from_str(r#"{"key":"F1","function":"FadeToBlack"}"#).unwrap();
        assert!(short.is_valid() && !short.ctrl && short.input.is_none());
    }
}
