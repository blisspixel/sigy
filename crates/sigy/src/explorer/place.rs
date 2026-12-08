//! Offline major-city and capital picker. Selection changes only the local cache filter
//! and Globe center; it never triggers a directory refresh, stream probe, or playback.

use sigy_service::discovery::{
    GeoRadiusFilter,
    places::{self, Place, PlacePage},
};

use super::{state::Key, text::sanitize};

pub(super) const RADIUS_STEPS_KM: [u32; 7] = [10, 25, 50, 100, 250, 500, 1000];
pub(super) const DEFAULT_RADIUS_INDEX: usize = 2; // 50 km

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlacePicker {
    pub query: String,
    pub country: String,
    pub locale: usize,
    pub radius_index: usize,
    pub page: Option<PlacePage>,
    pub selected: usize,
    pub issue: Option<String>,
    cursors: Vec<Option<String>>,
}

impl Eq for PlacePicker {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChosenPlace {
    pub radius: GeoRadiusFilter,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PlaceSelection {
    Continue,
    Cancel,
    Clear,
    Chosen(ChosenPlace),
    Quit,
}

impl PlacePicker {
    pub fn new(country: String, current: Option<&GeoRadiusFilter>) -> Self {
        let radius_index = current
            .and_then(|near| RADIUS_STEPS_KM.iter().position(|km| *km == near.radius_km))
            .unwrap_or(DEFAULT_RADIUS_INDEX);
        let mut picker = Self {
            query: String::new(),
            country,
            locale: 0,
            radius_index,
            page: None,
            selected: 0,
            issue: None,
            cursors: vec![None],
        };
        picker.load();
        picker
    }

    #[must_use]
    pub const fn radius_km(&self) -> u32 {
        RADIUS_STEPS_KM[self.radius_index]
    }

    pub fn handle(&mut self, key: Key) -> PlaceSelection {
        match key {
            Key::Escape => return PlaceSelection::Cancel,
            Key::Quit => return PlaceSelection::Quit,
            Key::Enter => {
                if let Some(entry) = self
                    .page
                    .as_ref()
                    .and_then(|page| page.entries.get(self.selected))
                    && let Ok(radius) = GeoRadiusFilter::from_degrees(
                        entry.latitude,
                        entry.longitude,
                        self.radius_km(),
                        Some(entry.id.clone()),
                        Some(places::VERSION.to_owned()),
                    )
                {
                    return PlaceSelection::Chosen(ChosenPlace {
                        radius,
                        label: place_summary(entry, self.radius_km()),
                    });
                }
            }
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down => {
                self.selected = self.selected.saturating_add(1).min(
                    self.page
                        .as_ref()
                        .map_or(0, |page| page.entries.len().saturating_sub(1)),
                );
            }
            Key::Left => {
                if self.cursors.len() > 1 {
                    self.cursors.pop();
                    self.load();
                }
            }
            Key::Right => {
                if let Some(cursor) = self.page.as_ref().and_then(|page| page.next_after.clone()) {
                    self.cursors.push(Some(cursor));
                    self.load();
                }
            }
            Key::Tab | Key::BackTab => {
                self.locale = (self.locale
                    + if key == Key::Tab {
                        1
                    } else {
                        places::LOCALES.len() - 1
                    })
                    % places::LOCALES.len();
                self.restart();
            }
            Key::Char('[') => {
                self.radius_index = self.radius_index.saturating_sub(1);
            }
            Key::Char(']') => {
                self.radius_index = (self.radius_index + 1).min(RADIUS_STEPS_KM.len() - 1);
            }
            Key::ClearInput => {
                if self.query.is_empty() {
                    return PlaceSelection::Clear;
                }
                self.query.clear();
                self.restart();
            }
            Key::Backspace => {
                super::search::remove_grapheme(&mut self.query);
                self.restart();
            }
            Key::Paste(text) => self.push(&text),
            Key::Char(character) => {
                let mut encoded = [0; 4];
                self.push(character.encode_utf8(&mut encoded));
            }
            Key::Redraw => {}
        }
        PlaceSelection::Continue
    }

    fn push(&mut self, text: &str) {
        for character in sanitize(text, 128).chars() {
            if self.query.len() + character.len_utf8() > 128 {
                break;
            }
            self.query.push(character);
        }
        self.restart();
    }

    fn restart(&mut self) {
        self.cursors = vec![None];
        self.load();
    }

    fn load(&mut self) {
        self.selected = 0;
        match places::page(
            &self.query,
            &self.country,
            places::LOCALES[self.locale],
            self.cursors.last().and_then(Option::as_deref),
        ) {
            Ok(page) => {
                self.page = Some(page);
                self.issue = None;
            }
            Err(error) => {
                self.page = None;
                self.issue = Some(sanitize(&error.to_string(), 256));
            }
        }
    }
}

pub(super) fn place_summary(entry: &Place, radius_km: u32) -> String {
    if entry.admin1.is_empty() {
        format!(
            "{} ({}) within {} km",
            sanitize(&entry.name, 64),
            sanitize(&entry.country_code, 4),
            radius_km
        )
    } else {
        format!(
            "{}, {} ({}) within {} km",
            sanitize(&entry.name, 64),
            sanitize(&entry.admin1, 48),
            sanitize(&entry.country_code, 4),
            radius_km
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_picker_resolves_multilingual_selection_and_steps_radius_offline() {
        let mut picker = PlacePicker::new(String::new(), None);
        assert_eq!(picker.radius_km(), 50);
        picker.handle(Key::Char(']'));
        assert_eq!(picker.radius_km(), 100);
        picker.handle(Key::Char('['));
        assert_eq!(picker.radius_km(), 50);
        picker.handle(Key::Paste("London".into()));
        let Some(page) = picker.page.as_ref() else {
            panic!("place page");
        };
        assert!(page.ambiguous);
        assert!(page.total_candidates >= 2);
        let PlaceSelection::Chosen(chosen) = picker.handle(Key::Enter) else {
            panic!("expected chosen place");
        };
        assert_eq!(chosen.radius.radius_km, 50);
        assert!(chosen.radius.place_id.is_some());
        assert_eq!(
            chosen.radius.dataset_version.as_deref(),
            Some(places::VERSION)
        );
    }

    #[test]
    fn clear_input_clears_query_then_clears_active_place_filter() {
        let mut picker = PlacePicker::new("CA".into(), None);
        picker.handle(Key::Paste("Montréal".into()));
        assert_eq!(picker.handle(Key::ClearInput), PlaceSelection::Continue);
        assert_eq!(picker.query, "");
        assert_eq!(picker.handle(Key::ClearInput), PlaceSelection::Clear);
    }
}
