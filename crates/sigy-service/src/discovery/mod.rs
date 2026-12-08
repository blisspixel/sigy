//! Directory observations are candidates, never authority to acquire a stream.

pub mod countries;
pub mod linked;
pub(crate) mod normalization;
pub mod ordered;
pub mod places;
pub(crate) mod radio_browser;

use crate::{
    Error, Result,
    sources::{HttpSource, NetworkScope, unsafe_display},
};
use serde::{Deserialize, Serialize};
use sigy_core::geo::LonLat;

pub const MAX_REFRESH_ROWS: u32 = 500;
pub const MAX_CACHED_STATIONS: u32 = 10_000;
/// Declared spherical mean Earth radius in kilometers (WGS84 mean radius).
pub const EARTH_MEAN_RADIUS_KM: f64 = 6_371.008_8;
pub const MIN_RADIUS_KM: u32 = 1;
pub const MAX_RADIUS_KM: u32 = 20_000;
const COORD_SCALE: f64 = 100_000.0;
const MAX_LAT_E5: i32 = 9_000_000;
const MAX_LON_E5: i32 = 18_000_000;
const RADIUS_TOLERANCE_KM: f64 = 1e-6;

/// Stated-radius filter over approximate Radio Browser directory coordinates.
/// Coordinates are stored in fixed 1e-5 degree units for exact equality and cursor hashing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeoRadiusFilter {
    pub center_lat_e5: i32,
    pub center_lon_e5: i32,
    pub radius_km: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_version: Option<String>,
}

impl GeoRadiusFilter {
    /// Quantizes finite WGS84 coordinates into fixed 1e-5 degree units.
    ///
    /// # Errors
    /// Rejects non-finite coordinates, out-of-range coordinates, or out-of-range radius.
    pub fn from_degrees(
        center_lat: f64,
        center_lon: f64,
        radius_km: u32,
        place_id: Option<String>,
        dataset_version: Option<String>,
    ) -> Result<Self> {
        let center_lat_e5 = quantize_e5(center_lat, -90.0..=90.0)?;
        let center_lon_e5 = quantize_e5(center_lon, -180.0..=180.0)?;
        let filter = Self {
            center_lat_e5,
            center_lon_e5,
            radius_km,
            place_id,
            dataset_version,
        };
        filter.validate()?;
        Ok(filter)
    }

    #[must_use]
    pub fn center_lat(&self) -> f64 {
        f64::from(self.center_lat_e5) / COORD_SCALE
    }

    #[must_use]
    pub fn center_lon(&self) -> f64 {
        f64::from(self.center_lon_e5) / COORD_SCALE
    }

    /// # Errors
    /// Rejects invalid coordinates, radius bounds, or mismatched place provenance.
    pub fn validate(&self) -> Result<()> {
        if !(-MAX_LAT_E5..=MAX_LAT_E5).contains(&self.center_lat_e5)
            || !(-MAX_LON_E5..=MAX_LON_E5).contains(&self.center_lon_e5)
        {
            return Err(Error::InvalidInput("geographic center coordinates"));
        }
        if !(MIN_RADIUS_KM..=MAX_RADIUS_KM).contains(&self.radius_km) {
            return Err(Error::InvalidInput("radius must be 1 to 20000 km"));
        }
        if let Some(place_id) = &self.place_id {
            validate_text(place_id, 64)?;
            let version = self
                .dataset_version
                .as_deref()
                .ok_or(Error::InvalidInput("place dataset version required"))?;
            if version != places::VERSION {
                return Err(Error::InvalidInput("place dataset version mismatch"));
            }
            let resolved = places::lookup(place_id)?;
            if resolved.lat_e5() != self.center_lat_e5 || resolved.lon_e5() != self.center_lon_e5 {
                return Err(Error::InvalidInput("place coordinates mismatch"));
            }
        } else if self.dataset_version.is_some() {
            return Err(Error::InvalidInput(
                "dataset version requires a place identity",
            ));
        }
        Ok(())
    }

    /// Spherical great-circle distance in kilometers using `sigy_core::geo::LonLat`.
    #[must_use]
    pub fn distance_km(&self, latitude: f64, longitude: f64) -> Option<f64> {
        distance_km(self.center_lat(), self.center_lon(), latitude, longitude)
    }

    /// Inclusive spherical distance check with declared 1e-6 km numerical tolerance.
    #[must_use]
    pub fn contains(&self, latitude: f64, longitude: f64) -> bool {
        self.distance_km(latitude, longitude)
            .is_some_and(|km| km <= f64::from(self.radius_km) + RADIUS_TOLERANCE_KM)
    }

    /// Coarse SQL prefilter bounds `(min_lat, max_lat, optional_lon_range)`.
    /// Near poles or across the antimeridian, longitude prefiltering is omitted so exact
    /// spherical distance decides without wrap bugs.
    #[must_use]
    pub fn bounding_box(&self) -> (f64, f64, Option<(f64, f64)>) {
        let lat = self.center_lat();
        let lon = self.center_lon();
        let angular_rad = (f64::from(self.radius_km) + 1.0) / EARTH_MEAN_RADIUS_KM;
        let dlat = angular_rad.to_degrees();
        let min_lat = (lat - dlat).max(-90.0);
        let max_lat = (lat + dlat).min(90.0);
        if min_lat <= -89.0 || max_lat >= 89.0 || angular_rad >= std::f64::consts::FRAC_PI_2 {
            return (min_lat, max_lat, None);
        }
        let cos_lat = lat.to_radians().cos();
        if cos_lat <= 1e-6 {
            return (min_lat, max_lat, None);
        }
        let ratio = (angular_rad.sin() / cos_lat).clamp(-1.0, 1.0);
        let dlon = ratio.asin().to_degrees() + 0.01;
        let min_lon = lon - dlon;
        let max_lon = lon + dlon;
        if min_lon < -180.0 || max_lon > 180.0 {
            (min_lat, max_lat, None)
        } else {
            (min_lat, max_lat, Some((min_lon, max_lon)))
        }
    }
}

/// Spherical great-circle distance in kilometers on the WGS84 mean-radius sphere.
#[must_use]
pub fn distance_km(lat_a: f64, lon_a: f64, lat_b: f64, lon_b: f64) -> Option<f64> {
    let a = LonLat::new(lon_a, lat_a).ok()?;
    let b = LonLat::new(lon_b, lat_b).ok()?;
    Some(a.angular_distance(b).to_radians() * EARTH_MEAN_RADIUS_KM)
}

pub(crate) fn quantize_e5(value: f64, range: std::ops::RangeInclusive<f64>) -> Result<i32> {
    if !value.is_finite() || !range.contains(&value) {
        return Err(Error::InvalidInput("geographic center coordinates"));
    }
    let rounded = (value * COORD_SCALE).round();
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.0}")
        .parse::<i32>()
        .map_err(|_| Error::InvalidInput("geographic center coordinates"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StationFilter {
    pub name: String,
    pub country: String,
    pub language: String,
    pub tag: String,
    pub healthy_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<GeoRadiusFilter>,
}

impl StationFilter {
    /// # Errors
    /// Rejects excessive or terminal-unsafe filters, malformed country codes, or invalid radius.
    pub fn validate(&self) -> Result<()> {
        for text in [&self.name, &self.language, &self.tag] {
            validate_text(text, 128)?;
        }
        if !self.country.is_empty()
            && (self.country.len() != 2 || !self.country.bytes().all(|b| b.is_ascii_uppercase()))
        {
            return Err(Error::InvalidInput("two-letter uppercase country code"));
        }
        if let Some(near) = &self.near {
            near.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshRequest {
    pub filter: StationFilter,
    pub limit: u32,
    pub offset: u32,
    pub mirror: Option<String>,
    pub network: NetworkScope,
}

impl std::fmt::Debug for RefreshRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefreshRequest")
            .field("filter", &self.filter)
            .field("limit", &self.limit)
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl RefreshRequest {
    /// # Errors
    /// Rejects unbounded requests, ambiguous mirror origins and implicit local grants.
    pub fn validate(&self) -> Result<()> {
        self.filter.validate()?;
        if self.filter.near.is_some() {
            return Err(Error::InvalidInput(
                "radius filter applies to local cache search, not directory refresh",
            ));
        }
        if !(1..=MAX_REFRESH_ROWS).contains(&self.limit) || self.offset > 100_000 {
            return Err(Error::InvalidInput("catalog page bounds"));
        }
        validate_mirror_origin(self.mirror.as_deref(), self.network)
    }
}

/// One explicit click. The provider's returned stream URL is not part of this request.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClickRequest {
    pub station_id: String,
    pub mirror: Option<String>,
    pub network: NetworkScope,
}

impl std::fmt::Debug for ClickRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClickRequest")
            .field("station_id", &self.station_id)
            .finish_non_exhaustive()
    }
}

impl ClickRequest {
    /// # Errors
    /// Rejects a malformed station UUID or an implicit local mirror.
    pub fn validate(&self) -> Result<()> {
        validate_station_id(&self.station_id)?;
        validate_mirror_origin(self.mirror.as_deref(), self.network)
    }
}

pub(crate) fn validate_mirror_origin(mirror: Option<&str>, network: NetworkScope) -> Result<()> {
    match mirror {
        Some(origin) => {
            let source = HttpSource::new("Radio Browser", origin, network)?;
            let url = reqwest::Url::parse(source.endpoint())
                .map_err(|_| Error::InvalidInput("mirror origin"))?;
            if url.path() != "/"
                || url.query().is_some()
                || (url.scheme() != "https" && matches!(network, NetworkScope::PublicInternet {}))
            {
                return Err(Error::InvalidInput(
                    "mirror must be an HTTPS origin, or an explicitly pinned HTTP origin",
                ));
            }
        }
        None if network != NetworkScope::PublicInternet {} => {
            return Err(Error::InvalidInput(
                "address pin requires an explicit mirror",
            ));
        }
        None => (),
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Station {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub country: String,
    pub state: String,
    pub languages: Vec<String>,
    pub language_codes: Vec<String>,
    pub tags: Vec<String>,
    pub codec: String,
    pub bitrate_kbps: u32,
    pub hls: bool,
    pub last_check_ok: Option<bool>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub stream_origin: String,
    pub observed_ms: i64,
    pub refresh_id: String,
}

impl Station {
    pub(crate) fn validate(&self) -> Result<()> {
        validate_station_id(&self.id)?;
        if self.provider != "radio_browser" || self.name.trim().is_empty() || self.observed_ms < 0 {
            return Err(Error::InvalidInput("station metadata"));
        }
        validate_text(&self.name, 256)?;
        validate_text(&self.state, 128)?;
        validate_text(&self.codec, 32)?;
        validate_text(&self.stream_origin, 2048)?;
        validate_text(&self.refresh_id, 128)?;
        for list in [&self.languages, &self.language_codes, &self.tags] {
            if list.len() > 32 {
                return Err(Error::InvalidInput("station label count"));
            }
            for text in list {
                validate_text(text, 128)?;
            }
        }
        StationFilter {
            country: self.country.clone(),
            ..StationFilter::default()
        }
        .validate()?;
        let coordinates_valid = match (self.latitude, self.longitude) {
            (None, None) => true,
            (Some(latitude), Some(longitude)) => {
                latitude.is_finite()
                    && longitude.is_finite()
                    && (-90.0..=90.0).contains(&latitude)
                    && (-180.0..=180.0).contains(&longitude)
            }
            _ => false,
        };
        if self.bitrate_kbps > 1_000_000 || !coordinates_valid {
            return Err(Error::InvalidInput("station measurements"));
        }
        Ok(())
    }
}

pub(crate) struct Candidate {
    pub station: Station,
    pub endpoint: String,
}
pub(crate) struct RefreshBatch {
    pub candidates: Vec<Candidate>,
    pub skipped: u32,
    pub origin: String,
}

pub(crate) fn validate_text(value: &str, maximum: usize) -> Result<()> {
    if value.len() > maximum || value.chars().any(unsafe_display) {
        return Err(Error::InvalidInput("directory text"));
    }
    Ok(())
}

pub(crate) fn validate_station_id(value: &str) -> Result<()> {
    if value.len() != 36
        || !value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
    {
        return Err(Error::InvalidInput("station UUID"));
    }
    Ok(())
}
