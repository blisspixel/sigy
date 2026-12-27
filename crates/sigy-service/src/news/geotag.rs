//! Offline text geotagging and cross-source corroboration types (#13 Phase 2).

use serde::{Deserialize, Serialize};

use super::NewsGeoOrigin;

/// Text-inferred place candidate stored separately from `source_declared` outlet coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsGeoInferenceView {
    pub source_id: String,
    pub item_id: String,
    pub item_revision: i64,
    pub place_id: String,
    pub geo_origin: NewsGeoOrigin,
    pub confidence_milli: u16,
    pub ambiguous: bool,
    pub matched_text: String,
    pub matched_script: String,
    pub disambiguation_basis: String,
    pub lat_e5: i32,
    pub lon_e5: i32,
    pub place_name: String,
    pub country_code: String,
    pub inferred_ms: i64,
}

/// Matched news item reference in a cross-source corroboration report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsCorroborationRef {
    pub source_id: String,
    pub source_name: String,
    pub item_id: String,
    pub revision: i64,
    pub repetition_group: String,
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_id: Option<String>,
    pub geo_origin: NewsGeoOrigin,
    pub observed_ms: i64,
    pub matched_excerpt: String,
    /// Present only when the excerpt comes from a stored translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_revision: Option<i64>,
}

/// Matched radio or podcast passage reference in a cross-source corroboration report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioCorroborationRef {
    pub recording_id: String,
    pub source_revision: String,
    pub source_name: String,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub cue_ordinal: i64,
    pub start_us: i64,
    pub end_us: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_code: Option<String>,
    pub observed_ms: i64,
    pub matched_excerpt: String,
    /// Present only when the excerpt comes from a stored translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_revision: Option<i64>,
}

/// Read-only cross-source corroboration proposal keeping independence unknown and syndicated copies collapsed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossSourceCorroborationReport {
    pub term: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_filter: Option<String>,
    pub window_hours: u32,
    pub status: String,
    pub independence: String,
    pub outlet_count: usize,
    pub distinct_repetition_group_count: usize,
    pub station_count: usize,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub news_matches: Vec<NewsCorroborationRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_matches: Vec<AudioCorroborationRef>,
}
