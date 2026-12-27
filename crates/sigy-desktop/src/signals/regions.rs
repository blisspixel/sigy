//! Geographic groupings derived from CLDR 48.2.0. See docs/explore.md for the
//! input, license and transformation. The viewing centers are approximate.
use crate::state::DesktopModel;
use eframe::egui::{self, Ui};
use sigy_service::discovery::{countries, places};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub name: &'static str,
    codes: &'static str,
    longitude: i16,
    latitude: i16,
}

impl Region {
    pub(super) fn includes(self, code: &str) -> bool {
        self.codes.split_whitespace().any(|c| c == code)
    }
    fn matches(self, term: &str) -> bool {
        let name = self.name.to_lowercase();
        name.contains(term) || name.replace("ern ", " ").contains(term)
    }
}

const fn area(name: &'static str, codes: &'static str, longitude: i16, latitude: i16) -> Region {
    Region {
        name,
        codes,
        longitude,
        latitude,
    }
}

const REGIONS: &[Region] = &[
    area(
        "Americas",
        "AG AI AR AW BB BL BM BO BQ BR BS BV BZ CA CL CO CR CU CW DM DO EC FK GD GF GL GP GS GT GY HN HT JM KN KY LC MF MQ MS MX NI PA PE PM PR PY SR SV SX TC TT US UY VC VE VG VI",
        -85,
        13,
    ),
    area(
        "Africa",
        "AO BF BI BJ BW CD CF CG CI CM CV DJ DZ EA EG EH ER ET GA GH GM GN GQ GW IC IO KE KM LR LS LY MA MG ML MR MU MW MZ NA NE NG RE RW SC SD SH SL SN SO SS ST SZ TD TF TG TN TZ UG YT ZA ZM ZW",
        20,
        3,
    ),
    area(
        "Europe",
        "AD AL AT AX BA BE BG BY CH CQ CZ DE DK EE ES FI FO FR GB GG GI GR HR HU IE IM IS IT JE LI LT LU LV MC MD ME MK MT NL NO PL PT RO RS RU SE SI SJ SK SM UA VA XK",
        18,
        50,
    ),
    area(
        "Asia",
        "AE AF AM AZ BD BH BN BT CN CY GE HK ID IL IN IQ IR JO JP KG KH KP KR KW KZ LA LB LK MM MN MO MV MY NP OM PH PK PS QA SA SG SY TH TJ TL TM TR TW UZ VN YE",
        93,
        34,
    ),
    area(
        "Oceania",
        "AC AQ AS AU CC CK CP CX DG FJ FM GU HM KI MH MP NC NF NR NU NZ PF PG PN PW SB TA TK TO TV UM VU WF WS",
        151,
        -17,
    ),
    area("Australasia", "AU CC CX HM NF NZ", 139, -28),
    area(
        "Caribbean",
        "AG AI AW BB BL BQ BS CU CW DM DO GD GP HT JM KN KY LC MF MQ MS PR SX TC TT VC VG VI",
        -74,
        18,
    ),
    area("Central America", "BZ CR GT HN MX NI PA SV", -88, 15),
    area("Central Asia", "KG KZ TJ TM UZ", 65, 43),
    area(
        "Eastern Africa",
        "BI DJ ER ET IO KE KM MG MU MW MZ RE RW SC SO SS TF TZ UG YT ZM ZW",
        38,
        0,
    ),
    area("Eastern Asia", "CN HK JP KP KR MN MO TW", 116, 35),
    area("Eastern Europe", "BG BY CZ HU MD PL RO RU SK UA", 33, 52),
    area(
        "Latin America",
        "AG AI AR AW BB BL BO BQ BR BS BV BZ CL CO CR CU CW DM DO EC FK GD GF GP GS GT GY HN HT JM KN KY LC MF MQ MS MX NI PA PE PR PY SR SV SX TC TT UY VC VE VG VI",
        -70,
        -5,
    ),
    area("Melanesia", "FJ NC PG SB VU", 159, -9),
    area("Micronesian Region", "FM GU KI MH MP NR PW UM", 151, 8),
    area("Middle Africa", "AO CD CF CG CM GA GQ ST TD", 17, 1),
    area(
        "North America",
        "AG AI AW BB BL BM BQ BS BZ CA CR CU CW DM DO GD GL GP GT HN HT JM KN KY LC MF MQ MS MX NI PA PM PR SV SX TC TT US VC VG VI",
        -100,
        44,
    ),
    area("Northern Africa", "DZ EA EG EH IC LY MA SD TN", 17, 27),
    area("Northern America", "BM CA GL PM US", -98, 49),
    area(
        "Northern Europe",
        "AX CQ DK EE FI FO GB GG IE IM IS JE LT LV NO SE SJ",
        14,
        59,
    ),
    area("Outlying Oceania", "AC AQ CP DG TA", 30, -68),
    area("Polynesia", "AS CK NU PF PN TK TO TV WF WS", -165, -15),
    area(
        "South America",
        "AR BO BR BV CL CO EC FK GF GS GY PE PY SR UY VE",
        -60,
        -16,
    ),
    area("Southeast Asia", "BN ID KH LA MM MY PH SG TH TL VN", 108, 6),
    area("Southern Africa", "BW LS NA SZ ZA", 24, -25),
    area("Southern Asia", "AF BD BT IN IR LK MV NP PK", 78, 24),
    area(
        "Southern Europe",
        "AD AL BA ES GI GR HR IT ME MK MT PT RS SI SM VA XK",
        15,
        41,
    ),
    area(
        "Sub-Saharan Africa",
        "AO BF BI BJ BW CD CF CG CI CM CV DJ ER ET GA GH GM GN GQ GW IO KE KM LR LS MG ML MR MU MW MZ NA NE NG RE RW SC SH SL SN SO SS ST SZ TD TF TG TZ UG YT ZA ZM ZW",
        20,
        -5,
    ),
    area(
        "Western Africa",
        "BF BJ CI CV GH GM GN GW LR ML MR NE NG SH SL SN TG",
        -1,
        10,
    ),
    area(
        "Western Asia",
        "AE AM AZ BH CY GE IL IQ JO KW LB OM PS QA SA SY TR YE",
        41,
        31,
    ),
    area("Western Europe", "AT BE CH DE FR LI LU MC NL", 5, 49),
];

fn countries_for(region: Option<Region>) -> impl Iterator<Item = &'static countries::Country> {
    static ALL: OnceLock<Vec<countries::Country>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut result = Vec::new();
        let mut cursor = None;
        while let Ok(list) = countries::page("", "en", cursor.as_deref()) {
            result.extend(list.entries);
            cursor = list.next_after;
            if cursor.is_none() {
                break;
            }
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    })
    .iter()
    .filter(move |c| region.is_none_or(|r| r.includes(&c.code)))
}

pub(super) fn choose_region(m: &mut DesktopModel, r: Region) {
    m.clear_station_filters();
    m.signals.comparison.reset();
    m.signals.region = Some(r);
    m.signals.news = true;
    m.signals.search.clear();
    m.camera
        .focus(f64::from(r.longitude), f64::from(r.latitude));
}

fn select_city(m: &mut DesktopModel, city: places::Place) {
    m.selected_country = None;
    m.select_place(Some(city));
    m.signals.search.clear();
    m.signals.news = true;
}

pub(super) fn suggestions(m: &mut DesktopModel, ui: &mut Ui) {
    let term = m.signals.search.trim().to_owned();
    if term.is_empty() {
        return;
    }
    let key = term.to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("matches")
        .max_height(205.0)
        .show(ui, |ui| {
            for &region in REGIONS.iter().filter(|r| r.matches(&key)) {
                if ui
                    .selectable_label(false, format!("{}   /   Region", region.name))
                    .clicked()
                {
                    choose_region(m, region);
                }
            }
            if let Ok(list) = countries::page(&term, "en", None) {
                for c in list.entries.into_iter().filter(|c| c.listed) {
                    if ui
                        .selectable_label(false, format!("{}   /   {}", c.name, c.code))
                        .clicked()
                    {
                        m.choose_country(c);
                    }
                }
            }
            if let Ok(list) = places::page(&term, "", "en", None) {
                for city in list.entries {
                    if ui
                        .selectable_label(
                            false,
                            format!("{}, {}   /   {}", city.name, city.country_code, city.admin1),
                        )
                        .clicked()
                    {
                        select_city(m, city);
                    }
                }
            }
        });
    if ui.small_button("Search this text in transcripts").clicked() {
        m.search_transcripts(term);
    }
}

pub(super) fn browse(m: &mut DesktopModel, ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("regions")
            .width(94.0)
            .selected_text("Regions")
            .show_ui(ui, |ui| {
                for &region in REGIONS {
                    if ui
                        .selectable_label(
                            m.signals.region.is_some_and(|r| r.name == region.name),
                            region.name,
                        )
                        .clicked()
                    {
                        choose_region(m, region);
                    }
                }
            });
        egui::ComboBox::from_id_salt("countries")
            .width(100.0)
            .selected_text("Countries")
            .show_ui(ui, |ui| {
                for c in countries_for(m.signals.region) {
                    if ui
                        .selectable_label(m.selected_country.as_ref() == Some(c), &c.name)
                        .clicked()
                    {
                        m.choose_country(c.clone());
                    }
                }
            });
        if let Some(code) = m
            .selected_country
            .as_ref()
            .map(|c| c.code.clone())
            .or_else(|| m.selected_place.as_ref().map(|p| p.country_code.clone()))
        {
            egui::ComboBox::from_id_salt("cities")
                .selected_text("Cities")
                .show_ui(ui, |ui| {
                    let cities = city_list(&code);
                    if cities.is_empty() {
                        ui.label("No indexed cities. Use transcript search for local names.");
                    }
                    for city in cities {
                        if ui
                            .selectable_label(false, format!("{}   /   {}", city.name, city.admin1))
                            .clicked()
                        {
                            select_city(m, city);
                        }
                    }
                });
        }
        if (m.signals.region.is_some()
            || m.selected_place.is_some()
            || m.selected_country.is_some())
            && ui.small_button("Worldwide").clicked()
        {
            m.clear_station_filters();
            m.signals.search.clear();
        }
    });
    if m.signals.region.is_some() {
        ui.label("Choose a country to browse radio or add a feed.");
    }
}

fn city_list(code: &str) -> Vec<places::Place> {
    let mut result = Vec::new();
    let mut cursor = None;
    while let Ok(list) = places::page("", code, "en", cursor.as_deref()) {
        result.extend(list.entries);
        cursor = list.next_after;
        if cursor.is_none() {
            break;
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

#[cfg(test)]
pub(super) fn africa_for_test() -> Option<Region> {
    REGIONS.iter().copied().find(|r| r.name == "Africa")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_selectable_territory_has_a_region_and_every_group_resolves() {
        assert_eq!(countries_for(None).count(), 257);
        for c in countries_for(None) {
            assert!(REGIONS.iter().any(|r| r.includes(&c.code)), "{}", c.code);
        }
        for &r in REGIONS {
            assert_eq!(
                countries_for(Some(r)).count(),
                r.codes.split_whitespace().count(),
                "{}",
                r.name
            );
        }
        for (name, code) in [
            ("East Africa", "KE"),
            ("Western Europe", "FR"),
            ("Polynesia", "TO"),
            ("Eastern Asia", "JP"),
            ("South America", "CL"),
            ("Caribbean", "HT"),
            ("North America", "CA"),
        ] {
            assert!(
                REGIONS
                    .iter()
                    .any(|r| r.matches(&name.to_lowercase()) && r.includes(code)),
                "{name}"
            );
        }
    }
    #[test]
    fn drill_down_reaches_cities_beyond_the_first_page() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = DesktopModel::new("test".into(), "dir".into(), crate::theme::ThemeMode::Dark);
        let asia = REGIONS.iter().find(|r| r.name == "Asia").ok_or("Asia")?;
        choose_region(&mut m, *asia);
        let country = countries_for(m.signals.region)
            .find(|c| c.code == "JP")
            .ok_or("Japan")?;
        m.choose_country(country.clone());
        let cities = city_list("JP");
        assert!(cities.len() > places::PAGE_SIZE);
        select_city(&mut m, cities.last().ok_or("city")?.clone());
        assert!(m.signals.region.is_none());
        assert!(m.build_station_filter().near.is_some());
        assert_eq!(city_list("AQ").len(), 0);
        Ok(())
    }
}
