//! First-use guidance is passive. Fetch keeps the existing confirmation.

use super::{Effect, Explorer, Key, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Welcome {
    Pending,
    Dismissed,
}

impl Explorer {
    pub(crate) fn welcome_visible(&self) -> bool {
        self.welcome == Welcome::Pending
            && self.directory.as_ref().is_some_and(|directory| {
                directory.maximum_stations > 0 && directory.cached_stations == 0
            })
    }

    pub(super) fn welcome_key(&mut self, key: &Key) -> Option<Effect> {
        if !self.welcome_visible()
            || self.text_entry()
            || self.context.is_some()
            || !(self.at_home() || self.workspace == Workspace::Explore)
        {
            return None;
        }
        match key {
            Key::Escape => {
                self.welcome = Welcome::Dismissed;
                Some(Effect::None)
            }
            Key::Char('e') => {
                self.note_message("Surprise me needs cached stations. R then y fetches one page.");
                Some(Effect::None)
            }
            _ => None,
        }
    }
}
