//! Bounded modal input. Only Enter can replay a selected direct key.

use super::{Effect, Explorer, Key, KeyList};
use crate::explorer::actions::{self, PaletteItem};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Palette {
    all: bool,
    query: String,
    cursor: usize,
}

impl Explorer {
    pub(crate) fn palette_rows(&self) -> Vec<PaletteItem> {
        let query = self.palette.query.to_lowercase();
        actions::palette_items(self, self.palette.all)
            .into_iter()
            .filter(|row| row.label.to_lowercase().contains(&query))
            .collect()
    }

    pub(crate) fn palette_heading(&self) -> String {
        let title = if self.palette.all {
            "Actions".to_owned()
        } else {
            format!(
                "Keys: {}",
                if self.at_home() {
                    "Home"
                } else {
                    self.workspace.task()
                }
            )
        };
        format!("{title}: {}", self.palette.query)
    }

    pub(crate) const fn palette_cursor(&self) -> usize {
        self.palette.cursor
    }

    pub(super) fn keys_key(&mut self, key: &Key) -> Option<Effect> {
        if !self.keys_open() {
            if self.text_entry() || !matches!(key, Key::Char('?' | ':')) {
                return None;
            }
            self.palette = Palette {
                all: matches!(key, Key::Char(':')),
                ..Palette::default()
            };
            self.menu = super::Menu::Closed;
            self.keys = KeyList::Open;
            return Some(Effect::None);
        }
        match key {
            Key::Escape => self.keys = KeyList::Closed,
            Key::Enter => return Some(self.accept_palette()),
            Key::Up => self.palette.cursor = self.palette.cursor.saturating_sub(1),
            Key::Down => {
                self.palette.cursor = self
                    .palette
                    .cursor
                    .saturating_add(1)
                    .min(self.palette_rows().len().saturating_sub(1));
            }
            Key::Backspace => {
                self.palette.query.pop();
                self.palette.cursor = 0;
            }
            Key::ClearInput => {
                self.palette.query.clear();
                self.palette.cursor = 0;
            }
            Key::Char(character) => self.filter_palette(&character.to_string()),
            Key::Paste(text) => self.filter_palette(text),
            _ => {}
        }
        Some(Effect::None)
    }

    fn filter_palette(&mut self, text: &str) {
        for character in text.chars().filter(|character| !character.is_control()) {
            if self.palette.query.chars().count() == 128 {
                break;
            }
            self.palette.query.push(character);
        }
        self.palette.cursor = 0;
    }

    fn accept_palette(&mut self) -> Effect {
        let Some(row) = self.palette_rows().get(self.palette.cursor).cloned() else {
            return Effect::None;
        };
        if let Some(reason) = row.reason {
            self.note_message(&reason);
            return Effect::None;
        }
        self.keys = KeyList::Closed;
        if let Some(key) = row.key {
            self.handle(key)
        } else {
            let command = self.copy_line();
            self.note_message(&command);
            Effect::None
        }
    }
}
