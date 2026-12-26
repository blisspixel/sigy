//! Place-first exploration of the local library. Network work stays opt-in.
use crate::{
    globe::MapStationPin,
    state::{DesktopCommand, DesktopModel, PendingAction, WorkspaceTab},
    theme::DesktopPalette,
};
use eframe::egui::{self, RichText, Ui};
use sigy_client::{NewsCoverageArea, NewsGeoOrigin, NewsMode, NewsSourceSpec, RedirectPolicy};
use sigy_service::{
    discovery::{countries, places},
    sources::{HttpSource, NetworkScope},
};

#[derive(Debug, Clone, Default)]
pub struct Signals {
    pub search: String,
    pub news: bool,
    pub africa: bool,
    pub library: Library,
    pub outlet: Option<String>,
    pub draft: Draft,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    pub outlets: Vec<Outlet>,
    pub items: Vec<Story>,
}

#[derive(Debug, Clone)]
pub struct Outlet {
    pub id: String,
    pub name: String,
    pub origin: String,
    pub area: NewsCoverageArea,
}

#[derive(Debug, Clone)]
pub struct Story {
    pub source: String,
    pub title: String,
    pub summary: String,
    pub fetched_ms: i64,
    pub revision: i64,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub id: String,
    pub name: String,
    pub url: String,
}

impl Draft {
    fn spec(&self, model: &DesktopModel) -> Result<NewsSourceSpec, String> {
        let city = model.selected_place.as_ref();
        let country_code = city
            .map(|p| &p.country_code)
            .or_else(|| model.selected_country.as_ref().map(|c| &c.code))
            .ok_or("Select a country or city first.")?
            .clone();
        let network = NetworkScope::PublicInternet {};
        let url = self.url.trim();
        if !url.starts_with("https://") {
            return Err("Enter a public HTTPS feed URL.".into());
        }
        let origin = HttpSource::new(self.name.trim(), url, network)
            .map_err(|e| e.to_string())?
            .origin();
        let spec = NewsSourceSpec {
            id: self.id.trim().into(),
            name: self.name.trim().into(),
            origin,
            network,
            mode: NewsMode::Feed,
            feed_url: Some(url.into()),
            language_hint: None,
            redirects: RedirectPolicy::Deny,
            poll_floor_ms: sigy_service::news::DEFAULT_POLL_FLOOR_MS,
            coverage: NewsCoverageArea {
                country_code,
                city: city.map(|p| p.name.clone()),
                lat_e5: city.map(places::Place::lat_e5),
                lon_e5: city.map(places::Place::lon_e5),
                radius_km: None,
                geo_origin: NewsGeoOrigin::SourceDeclared,
            },
            scrape: None,
        };
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Add(Box<NewsSourceSpec>),
    Fetch { id: String, origin: String },
}
impl Change {
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Add(spec) => format!(
                "Save {} ({}) from {} for {}, {} in this library? This creates an immutable source without contacting it.",
                spec.name,
                spec.id,
                spec.origin,
                spec.coverage.city.as_deref().unwrap_or("country coverage"),
                spec.coverage.country_code
            ),
            Self::Fetch { id, origin } => format!(
                "Request a news refresh for {id} at {origin}? This contacts the configured source and may fetch articles under its saved policy."
            ),
        }
    }
}

// Geographic grouping for browsing the offline country index, including territories.
const AFRICA: &str = "DZ AO BJ BW BF BI CV CM CF TD KM CG CD CI DJ EG GQ ER SZ ET GA GM GH GN GW KE LS LR LY MG MW ML MR MU YT MA MZ NA NE NG RE RW SH ST SN SC SL SO ZA SS SD TZ TG TN UG EH ZM ZW IO TF";
fn african(code: &str) -> bool {
    AFRICA.split_whitespace().any(|c| c == code)
}

pub(crate) fn area_matches(m: &DesktopModel, area: &NewsCoverageArea) -> bool {
    if let Some(city) = &m.selected_place {
        return area.country_code == city.country_code
            && area.city.as_ref().is_some_and(|name| {
                name.to_lowercase() == city.name.to_lowercase()
                    || name.to_lowercase() == city.english_name.to_lowercase()
            });
    }
    if let Some(c) = &m.selected_country {
        return area.country_code == c.code;
    }
    !m.signals.africa || african(&area.country_code)
}

fn mentions(text: &str, name: &str) -> bool {
    let needle = name.trim().to_lowercase();
    let lower = text.to_lowercase();
    !needle.is_empty()
        && lower.match_indices(&needle).any(|(pos, _)| {
            !lower[..pos].ends_with(char::is_alphanumeric)
                && !lower[pos + needle.len()..].starts_with(char::is_alphanumeric)
        })
}

impl DesktopModel {
    #[must_use]
    pub fn area_label(&self) -> &str {
        self.selected_place
            .as_ref()
            .map(|p| p.name.as_str())
            .or_else(|| self.selected_country.as_ref().map(|c| c.name.as_str()))
            .unwrap_or(if self.signals.africa {
                "Africa"
            } else {
                "Worldwide"
            })
    }

    fn outlets(&self) -> impl Iterator<Item = &Outlet> {
        self.signals
            .library
            .outlets
            .iter()
            .filter(|o| area_matches(self, &o.area))
    }

    fn stories(&self) -> impl Iterator<Item = (&Story, &Outlet, bool)> {
        self.signals.library.items.iter().filter_map(|s| {
            let outlet = self
                .signals
                .library
                .outlets
                .iter()
                .find(|o| o.id == s.source)?;
            if self
                .signals
                .outlet
                .as_ref()
                .is_some_and(|id| *id != s.source)
            {
                return None;
            }
            let mentioned = self
                .selected_place
                .as_ref()
                .is_some_and(|p| mentions(&s.title, &p.name) || mentions(&s.summary, &p.name));
            (mentioned || area_matches(self, &outlet.area)).then_some((s, outlet, mentioned))
        })
    }

    #[must_use]
    pub fn signal_pins(&self) -> Vec<MapStationPin> {
        if !self.signals.news {
            return self.map_pins();
        }
        self.outlets()
            .filter_map(|o| {
                Some(MapStationPin {
                    id: o.id.clone(),
                    name: o.name.clone(),
                    lon: f64::from(o.area.lon_e5?) / 100_000.0,
                    lat: f64::from(o.area.lat_e5?) / 100_000.0,
                    selected: self.signals.outlet.as_ref() == Some(&o.id),
                    favorite: false,
                })
            })
            .collect()
    }
    fn choose_country(&mut self, c: countries::Country) {
        if let Ok(page) = places::page("", &c.code, "en", None)
            && let Some(city) = page.entries.first()
        {
            self.camera.focus(city.longitude, city.latitude);
        }
        self.select_country(Some(c));
        self.signals.search.clear();
        self.signals.news = true;
    }
    fn region(&mut self) {
        self.clear_station_filters();
        self.signals.africa = true;
        self.signals.news = true;
        self.signals.search.clear();
        self.camera.focus(20.0, 3.0);
    }
}

fn suggestions(m: &mut DesktopModel, ui: &mut Ui) {
    let term = m.signals.search.trim().to_owned();
    if !term.is_empty() {
        if "africa".starts_with(&term.to_lowercase())
            && ui.selectable_label(false, "Africa   /   Region").clicked()
        {
            m.region();
        }
        if let Ok(list) = countries::page(&term, "en", None) {
            for c in list.entries.into_iter().take(3) {
                if ui
                    .selectable_label(false, format!("{}   /   {}", c.name, c.code))
                    .clicked()
                {
                    m.choose_country(c);
                }
            }
        }
        if let Ok(list) = places::page(&term, "", "en", None) {
            for city in list.entries.into_iter().take(5) {
                if ui
                    .selectable_label(
                        false,
                        format!("{}, {}   /   City", city.name, city.country_code),
                    )
                    .clicked()
                {
                    m.selected_country = None;
                    m.select_place(Some(city));
                    m.signals.search.clear();
                    m.signals.news = true;
                }
            }
        }
    }
}

pub(crate) fn location(m: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    ui.label(RichText::new(m.area_label()).size(22.0).strong());
    ui.add(
        egui::TextEdit::singleline(&mut m.signals.search)
            .hint_text("City, country or Africa")
            .desired_width(f32::INFINITY)
            .margin(8),
    );
    suggestions(m, ui);
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("Africa").clicked() {
            m.region();
        }
        if (m.signals.africa || m.selected_place.is_some() || m.selected_country.is_some())
            && ui.small_button("Worldwide").clicked()
        {
            m.clear_station_filters();
            m.signals.search.clear();
        }
    });
    if m.signals.africa {
        egui::ComboBox::from_id_salt("africa")
            .selected_text("Choose a country for radio")
            .show_ui(ui, |ui| {
                for code in AFRICA.split_whitespace() {
                    if let Ok(page) = countries::page(code, "en", None)
                        && let Some(c) = page.entries.into_iter().find(|c| c.code == code)
                        && ui.selectable_label(false, &c.name).clicked()
                    {
                        m.choose_country(c);
                    }
                }
            });
    }
    if m.selected_place.is_some() || m.selected_country.is_some() {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Search transcripts")
                .on_hover_text("Search the local archive for this place name")
                .clicked()
            {
                m.reader.archive_term = m.area_label().into();
                m.reader.archive_page = None;
                m.queue_archive_search();
                m.select_tab(WorkspaceTab::Reader);
            }
        });
    }
    ui.add_space(7.0);
    ui.horizontal_wrapped(|ui| {
        let count = m.outlets().count();
        ui.selectable_value(&mut m.signals.news, true, format!("News   {count}"))
            .on_hover_text("Saved outlets covering this area");
        ui.add_enabled_ui(!m.signals.africa, |ui| {
            let label = m
                .station_page
                .as_ref()
                .filter(|_| !m.stations_loading() && !m.signals.africa)
                .map_or_else(
                    || "Radio".to_string(),
                    |page| format!("Radio   {}", page.entries.len()),
                );
            ui.selectable_value(&mut m.signals.news, false, label)
                .on_hover_text("Stations on the current filtered page");
        });
    });
    if m.signals.news {
        ui.label(RichText::new("Saved outlets and articles").color(p.text_muted));
    }
}

pub(crate) fn sidebar(m: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    ui.separator();
    if let Some(message) = &m.signals.error {
        ui.colored_label(p.warn, message);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Reload library").clicked() {
            m.pending_commands.push(DesktopCommand::LoadNews);
        }
        if m.signals.outlet.is_some() && ui.button("All outlets").clicked() {
            m.signals.outlet = None;
        }
    });
    if m.selected_country.is_some() || m.selected_place.is_some() {
        ui.collapsing("Add RSS or Atom feed", |ui| {
            ui.label("Only add public feeds you may use. This place sets the outlet's coverage.");
            let draft = &mut m.signals.draft;
            for (field, hint) in [
                (&mut draft.name, "Outlet name"),
                (&mut draft.id, "Unique ID"),
                (&mut draft.url, "https://..."),
            ] {
                ui.add(
                    egui::TextEdit::singleline(field)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                );
            }
            if ui.button("Review feed...").clicked() {
                match m.signals.draft.spec(m) {
                    Ok(spec) => {
                        m.request_confirmation(PendingAction::News(Change::Add(Box::new(spec))));
                    }
                    Err(message) => m.signals.error = Some(message),
                }
            }
        });
    } else {
        ui.label("Select a city or country to add a public feed.");
    }
    let outlets = m.outlets().cloned().collect::<Vec<_>>();
    if outlets.is_empty() {
        ui.label("No outlets saved for this area.");
    }
    for o in outlets {
        ui.separator();
        if ui
            .selectable_label(m.signals.outlet.as_ref() == Some(&o.id), &o.name)
            .clicked()
        {
            m.signals.outlet = Some(o.id.clone());
            if let (Some(lon), Some(lat)) = (o.area.lon_e5, o.area.lat_e5) {
                m.camera
                    .focus(f64::from(lon) / 100_000.0, f64::from(lat) / 100_000.0);
            }
        }
        ui.label(
            RichText::new(format!(
                "{}   /   {}",
                o.area.city.as_deref().unwrap_or("National"),
                o.area.country_code
            ))
            .color(p.text_muted),
        )
        .on_hover_text(&o.origin);
        if ui.small_button("Fetch news...").clicked() {
            m.request_confirmation(PendingAction::News(Change::Fetch {
                id: o.id,
                origin: o.origin,
            }));
        }
    }
}

pub(crate) fn articles(m: &DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    let mut stories = m.stories().peekable();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Local news").size(21.0).strong());
        ui.label(RichText::new("Sample of up to 32 recent articles").color(p.text_muted));
    });
    if stories.peek().is_none() {
        ui.label("No matching articles in this sample. Fetch a configured outlet, then reload the library.");
    }
    for (story, outlet, mentioned) in stories {
        crate::theme::surface(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&outlet.name).strong());
                ui.label(
                    RichText::new(if mentioned {
                        "Place name in text"
                    } else {
                        "Outlet coverage"
                    })
                    .color(p.text_muted),
                );
                let mins = m
                    .utc_unix_seconds
                    .saturating_sub(story.fetched_ms.div_euclid(1000))
                    .max(0)
                    / 60;
                let age = if mins < 60 {
                    format!("{mins}m")
                } else if mins < 1440 {
                    format!("{}h", mins / 60)
                } else {
                    format!("{}d", mins / 1440)
                };
                ui.label(
                    RichText::new(format!("Saved {age} ago   /   v{}", story.revision))
                        .color(p.text_muted),
                );
            });
            ui.label(RichText::new(&story.title).size(18.0).strong());
            if !story.summary.is_empty() {
                ui.label(&story.summary);
            }
            if let Some(url) = &story.url
                && ui.small_button("Copy article URL").clicked()
            {
                ui.ctx().copy_text(url.clone());
            }
        });
        ui.add_space(6.0);
    }
}

pub(crate) async fn load(client: &sigy_client::SigyClient) -> sigy_client::Result<Library> {
    let outlets = client
        .news_list_sources()
        .await?
        .sources
        .into_iter()
        .map(|s| Outlet {
            id: s.id,
            name: s.name,
            origin: s.origin,
            area: s.coverage,
        })
        .collect();
    let items = client
        .news_list_items(None, 32)
        .await?
        .items
        .into_iter()
        .map(|s| Story {
            source: s.source_id,
            title: s
                .title
                .unwrap_or_else(|| "Untitled article".into())
                .chars()
                .take(240)
                .collect(),
            summary: if s.summary_text.is_empty() {
                s.body_text
            } else {
                s.summary_text
            }
            .chars()
            .take(400)
            .collect(),
            fetched_ms: s.fetched_ms,
            revision: s.revision,
            url: s.canonical_url,
        })
        .collect();
    Ok(Library { outlets, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::BackendEvent;
    use crate::theme::ThemeMode;
    #[test]
    fn place_coverage_and_story_mentions_are_independent() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut m = DesktopModel::new("test".into(), "library".into(), ThemeMode::Dark);
        assert_eq!(m.area_label(), "Worldwide");
        let draft = Draft {
            id: "wire".into(),
            name: "Example".into(),
            url: "https://example.invalid/feed".into(),
        };
        assert!(draft.spec(&m).is_err());
        m.select_place(Some(places::resolve("Nairobi", "KE")?));
        let spec = draft.spec(&m)?;
        assert_eq!(spec.origin, "https://example.invalid");
        assert_eq!(spec.coverage.city.as_deref(), Some("Nairobi"));
        assert_eq!(spec.redirects, RedirectPolicy::Deny);
        let mut outside = spec.coverage.clone();
        outside.country_code = "GB".into();
        outside.city = None;
        outside.lat_e5 = None;
        outside.lon_e5 = None;
        let mut library = Library::default();
        for (name, area, title) in [
            ("Local", spec.coverage.clone(), "Library opens"),
            ("Abroad", outside, "From NAIROBI, today"),
        ] {
            library.outlets.push(Outlet {
                id: name.into(),
                name: name.into(),
                area,
                origin: spec.origin.clone(),
            });
            library.items.push(Story {
                source: name.into(),
                title: title.into(),
                summary: "Details".into(),
                fetched_ms: 0,
                revision: 1,
                url: Some("https://example.invalid/a".into()),
            });
        }
        m.apply_event(BackendEvent::NewsLoaded(Ok(library)));
        m.signals.news = true;
        assert_eq!(m.area_label(), "Nairobi");
        assert_eq!(m.signal_pins().len(), 1);
        assert_eq!(
            m.stories()
                .map(|(_, _, mention)| mention)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert!(!mentions("Nairobians", "Nairobi"));
        m.signals.search = "Nairobi".into();
        render(&mut m);
        m.signals.outlet = Some("Local".into());
        assert_eq!(m.stories().count(), 1);
        m.region();
        assert_eq!(m.area_label(), "Africa");
        assert_eq!(m.stories().count(), 1);
        assert_eq!(m.signals.outlet, None);
        render(&mut m);
        assert!(
            m.take_commands()
                .iter()
                .all(|c| matches!(c, DesktopCommand::SearchStations { .. }))
        );
        let kenya = countries::page("Kenya", "en", None)?
            .entries
            .into_iter()
            .find(|c| c.code == "KE")
            .ok_or("Kenya missing")?;
        m.choose_country(kenya);
        assert_eq!(m.area_label(), "Kenya");
        assert_eq!(m.stories().count(), 1);
        assert_eq!(m.build_station_filter().country, "KE");
        let _ = m.take_commands();
        let action = PendingAction::News(Change::Add(Box::new(spec)));
        assert!(action.summary("").contains("Nairobi"));
        m.request_confirmation(action);
        m.cancel_confirmation();
        assert_eq!(m.take_commands(), Vec::<DesktopCommand>::new());
        let fetch = PendingAction::News(Change::Fetch {
            id: "wire".into(),
            origin: "https://example.invalid".into(),
        });
        assert!(fetch.summary("").contains("example.invalid"));
        m.request_confirmation(fetch);
        m.confirm_pending_action();
        assert!(matches!(
            m.take_commands().as_slice(),
            [DesktopCommand::ChangeNews(Change::Fetch { .. })]
        ));
        Ok(())
    }

    fn render(m: &mut DesktopModel) {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let p = ThemeMode::Dark.resolve_palette(None);
            location(m, ui, &p);
            sidebar(m, ui, &p);
            articles(m, ui, &p);
        });
        assert!(output.shapes.len() > 5);
        output.textures_delta.clear();
    }
}
