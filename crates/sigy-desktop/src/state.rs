//! Sans-IO workstation state machine for Sigy Desktop.
//!
//! All user interactions, offline country/place lookups, DVR range math, and backend
//! event ingestion live here so they are 100% deterministic and unit-testable without a
//! GPU or display server.

use std::time::{SystemTime, UNIX_EPOCH};

use sigy_client::{
    EventUpdate, MeterFrame, OrderedStationPage, PlaybackView, RecordingPage, ServiceEventKind,
    StationFilter, WorkspaceSummary,
};
use sigy_service::{
    discovery::{
        GeoRadiusFilter, Station,
        countries::{self, Country},
        places::{self, Place},
    },
    storage::dvr::Recording,
};

use crate::{
    globe::{GlobeCamera, MapStationPin},
    theme::ThemeMode,
};

/// Top-level native desktop workstation sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceTab {
    #[default]
    WorldDesk,
    RadioDvr,
    SystemStatus,
}

impl WorkspaceTab {
    /// Display title for top navigation tabs.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WorldDesk => "World Desk",
            Self::RadioDvr => "Radio DVR",
            Self::SystemStatus => "System & Doctor",
        }
    }
}

/// Live connectivity state against the shared local `sigy-service` instance.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionState {
    #[default]
    Connecting,
    Connected {
        event_cursor: u64,
        service_pid: Option<u32>,
        uptime_seconds: Option<u64>,
    },
    Resyncing,
    ServiceStopping,
    Disconnected(String),
}

/// Asynchronous commands emitted by the UI and executed on the Tokio `SigyClient` bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopCommand {
    RefreshAll {
        filter: StationFilter,
        favorites_only: bool,
    },
    SearchStations {
        filter: StationFilter,
        favorites_only: bool,
    },
    RefreshRecordings,
    PlaybackAttach {
        session_id: String,
        recording_id: String,
    },
    PlaybackPause {
        session_id: String,
    },
    PlaybackSeek {
        session_id: String,
        seek_us: u64,
    },
    PlaybackLive {
        session_id: String,
    },
    PlaybackDetach {
        session_id: String,
    },
    RefreshPlaybackSessions,
}

/// Asynchronous events returned by the Tokio `SigyClient` bridge to the UI thread.
#[derive(Debug, Clone)]
pub enum BackendEvent {
    WorkspaceLoaded(Box<WorkspaceSummary>),
    StationsLoaded(Box<OrderedStationPage>),
    RecordingsLoaded(Box<RecordingPage>),
    PlaybackUpdated(PlaybackView),
    PlaybackSessionsLoaded(Vec<PlaybackView>),
    ServiceEvents(EventUpdate),
    MeterUpdated(MeterFrame),
    Notice(String),
    Error(String),
}

/// Complete UI-independent workstation state driven by `render_ui` and `DesktopBridge`.
#[derive(Debug, Clone)]
pub struct DesktopModel {
    pub client_id: String,
    pub data_dir_display: String,
    pub tab: WorkspaceTab,
    pub theme_mode: ThemeMode,
    pub connection: ConnectionState,
    pub utc_unix_seconds: i64,

    // World Listening Desk
    pub camera: GlobeCamera,
    pub name_query: String,
    pub country_query: String,
    pub country_matches: Vec<Country>,
    pub selected_country: Option<Country>,
    pub place_query: String,
    pub place_matches: Vec<Place>,
    pub selected_place: Option<Place>,
    pub radius_km: u32,
    pub language_query: String,
    pub tag_query: String,
    pub favorites_only: bool,
    pub healthy_only: bool,
    pub station_page: Option<OrderedStationPage>,
    pub selected_station_id: Option<String>,

    // Radio DVR Workstation
    pub recordings: Vec<Recording>,
    pub selected_recording_id: Option<String>,
    pub playback_sessions: Vec<PlaybackView>,
    pub active_session_id: Option<String>,
    pub range_start_us: Option<u64>,
    pub range_end_us: Option<u64>,
    pub meter: MeterFrame,
    pub next_session_seq: u32,

    // System & Doctor
    pub workspace: Option<WorkspaceSummary>,

    // User feedback banner
    pub status_banner: Option<String>,
    pub last_error: Option<String>,
    pub pending_commands: Vec<DesktopCommand>,
}

impl DesktopModel {
    /// Initialize workstation state with offline country and place reference lists ready.
    #[must_use]
    pub fn new(client_id: String, data_dir_display: String, theme_mode: ThemeMode) -> Self {
        let mut model = Self {
            client_id,
            data_dir_display,
            tab: WorkspaceTab::WorldDesk,
            theme_mode,
            connection: ConnectionState::Connecting,
            utc_unix_seconds: current_unix_seconds(),
            camera: GlobeCamera::default(),
            name_query: String::new(),
            country_query: String::new(),
            country_matches: Vec::new(),
            selected_country: None,
            place_query: String::new(),
            place_matches: Vec::new(),
            selected_place: None,
            radius_km: 150,
            language_query: String::new(),
            tag_query: String::new(),
            favorites_only: false,
            healthy_only: false,
            station_page: None,
            selected_station_id: None,
            recordings: Vec::new(),
            selected_recording_id: None,
            playback_sessions: Vec::new(),
            active_session_id: None,
            range_start_us: None,
            range_end_us: None,
            meter: MeterFrame::silent(0),
            next_session_seq: 1,
            workspace: None,
            status_banner: Some(
                "Connecting to local sigy-service (zero direct catalog handles).".into(),
            ),
            last_error: None,
            pending_commands: Vec::new(),
        };
        model.refresh_offline_countries();
        model.refresh_offline_places();
        model
    }

    /// Build the exact validated [`StationFilter`] corresponding to current desk controls.
    #[must_use]
    pub fn build_station_filter(&self) -> StationFilter {
        let near = self.selected_place.as_ref().and_then(|place| {
            GeoRadiusFilter::from_degrees(
                place.latitude,
                place.longitude,
                self.radius_km.clamp(1, 20_000),
                Some(place.id.clone()),
                Some(places::VERSION.to_owned()),
            )
            .ok()
        });
        StationFilter {
            name: self.name_query.trim().to_owned(),
            country: self
                .selected_country
                .as_ref()
                .map_or_else(String::new, |country| country.code.clone()),
            language: self.language_query.trim().to_owned(),
            tag: self.tag_query.trim().to_owned(),
            healthy_only: self.healthy_only,
            near,
        }
    }

    /// Queue a full refresh of workspace summary, filtered stations, and recordings.
    pub fn queue_refresh_all(&mut self) {
        self.pending_commands.push(DesktopCommand::RefreshAll {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
        });
    }

    /// Queue a cached station search using the current filters (zero remote network fetch).
    pub fn queue_station_search(&mut self) {
        self.pending_commands.push(DesktopCommand::SearchStations {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
        });
    }

    /// Refresh offline 257-territory country lookup matches from bundled CLDR reference data.
    pub fn refresh_offline_countries(&mut self) {
        if let Ok(page) = countries::page(&self.country_query, "en", None) {
            self.country_matches = page.entries;
        }
    }

    /// Refresh offline 2,639-place `GeoNames` lookup matches bounded by optional selected country.
    pub fn refresh_offline_places(&mut self) {
        let country_code = self
            .selected_country
            .as_ref()
            .map_or("", |country| country.code.as_str());
        if let Ok(page) = places::page(&self.place_query, country_code, "en", None) {
            self.place_matches = page.entries;
        }
    }

    /// Select an offline country filter and update dependent offline place matches.
    pub fn select_country(&mut self, country: Option<Country>) {
        self.selected_country = country;
        self.selected_place = None;
        self.refresh_offline_places();
        self.queue_station_search();
    }

    /// Select an offline `GeoNames` place, focus the globe there, and apply radius search.
    pub fn select_place(&mut self, place: Option<Place>) {
        if let Some(chosen) = &place {
            self.camera.focus(chosen.longitude, chosen.latitude);
        }
        self.selected_place = place;
        self.queue_station_search();
    }

    /// Build [`MapStationPin`] markers for all cached stations that carry directory coordinates.
    #[must_use]
    pub fn map_pins(&self) -> Vec<MapStationPin> {
        let Some(page) = &self.station_page else {
            return Vec::new();
        };
        page.entries
            .iter()
            .filter_map(|station| {
                let lat = station.latitude?;
                let lon = station.longitude?;
                Some(MapStationPin {
                    id: station.id.clone(),
                    name: station.name.clone(),
                    lon,
                    lat,
                    selected: self.selected_station_id.as_deref() == Some(station.id.as_str()),
                    favorite: page.favorite_ids.contains(&station.id),
                })
            })
            .collect()
    }

    /// Currently inspected station from the cached search page.
    #[must_use]
    pub fn selected_station(&self) -> Option<&Station> {
        let id = self.selected_station_id.as_deref()?;
        self.station_page
            .as_ref()?
            .entries
            .iter()
            .find(|station| station.id == id)
    }

    /// Currently selected recording in the Radio DVR workstation.
    #[must_use]
    pub fn selected_recording(&self) -> Option<&Recording> {
        let id = self.selected_recording_id.as_deref()?;
        self.recordings.iter().find(|rec| rec.id == id)
    }

    /// Currently active desktop-owned playback session (if attached to the selected recording).
    #[must_use]
    pub fn active_playback(&self) -> Option<&PlaybackView> {
        if let Some(active_id) = self.active_session_id.as_deref()
            && let Some(found) = self
                .playback_sessions
                .iter()
                .find(|session| session.id == active_id)
        {
            return Some(found);
        }
        let rec_id = self.selected_recording_id.as_deref()?;
        self.playback_sessions
            .iter()
            .find(|session| session.recording_id == rec_id && session.state != "closed")
    }

    /// Allocate a unique client-scoped playback session ID and queue `PlaybackAttach`.
    pub fn attach_selected_recording(&mut self) {
        let Some(recording_id) = self.selected_recording_id.clone() else {
            self.last_error = Some("Select a published recording first.".into());
            return;
        };
        let seq = self.next_session_seq;
        self.next_session_seq = self.next_session_seq.saturating_add(1);
        let session_id = format!("{}-s{seq}", self.client_id);
        self.pending_commands.push(DesktopCommand::PlaybackAttach {
            session_id,
            recording_id,
        });
    }

    /// Queue pause on the active client-owned playback session.
    pub fn pause_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackPause { session_id });
        }
    }

    /// Queue seek on the active client-owned playback session.
    pub fn seek_active_playback(&mut self, seek_us: u64) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands.push(DesktopCommand::PlaybackSeek {
                session_id,
                seek_us,
            });
        }
    }

    /// Queue relative delta seek (`+/- 10s`) on the active client-owned playback session.
    pub fn seek_relative_us(&mut self, delta_us: i64) {
        let Some(play) = self.active_playback() else {
            return;
        };
        let next_us = if delta_us < 0 {
            play.playhead_us.saturating_sub(delta_us.unsigned_abs())
        } else {
            play.playhead_us.saturating_add(delta_us.unsigned_abs())
        };
        self.seek_active_playback(next_us);
    }

    /// Queue parking on the live sealed edge of the active playback session.
    pub fn park_live_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackLive { session_id });
        }
    }

    /// Queue detaching only this desktop client's active playback session.
    pub fn detach_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackDetach { session_id });
        }
    }

    /// Drain queued commands to dispatch over the async bridge.
    pub fn take_commands(&mut self) -> Vec<DesktopCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    /// Apply one asynchronous [`BackendEvent`] to the desktop model cleanly.
    pub fn apply_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::WorkspaceLoaded(summary) => {
                self.connection = ConnectionState::Connected {
                    event_cursor: summary.event_cursor,
                    service_pid: summary.service.as_ref().map(|svc| svc.process_id),
                    uptime_seconds: summary.service.as_ref().map(|svc| svc.uptime_seconds),
                };
                self.playback_sessions
                    .clone_from(&summary.my_playback_sessions);
                if self.active_session_id.is_none() {
                    self.active_session_id = summary
                        .my_playback_sessions
                        .first()
                        .map(|view| view.id.clone());
                }
                self.workspace = Some(*summary);
                self.last_error = None;
                self.status_banner = Some("Connected to shared local sigy-service.".into());
            }
            BackendEvent::StationsLoaded(page) => {
                if self
                    .selected_station_id
                    .as_deref()
                    .is_some_and(|id| !page.entries.iter().any(|station| station.id == id))
                {
                    self.selected_station_id = None;
                }
                if self.selected_station_id.is_none() {
                    self.selected_station_id = page.entries.first().map(|s| s.id.clone());
                }
                self.station_page = Some(*page);
            }
            BackendEvent::RecordingsLoaded(page) => {
                self.recordings = page.entries;
                if self
                    .selected_recording_id
                    .as_deref()
                    .is_some_and(|id| !self.recordings.iter().any(|rec| rec.id == id))
                {
                    self.selected_recording_id = None;
                }
                if self.selected_recording_id.is_none() {
                    self.selected_recording_id = self.recordings.first().map(|rec| rec.id.clone());
                }
            }
            BackendEvent::PlaybackUpdated(view) => {
                if view.state == "closed" {
                    self.playback_sessions.retain(|s| s.id != view.id);
                    if self.active_session_id.as_deref() == Some(view.id.as_str()) {
                        self.active_session_id = None;
                    }
                    self.status_banner = Some(format!("Detached playback session {}.", view.id));
                } else {
                    if let Some(existing) =
                        self.playback_sessions.iter_mut().find(|s| s.id == view.id)
                    {
                        *existing = view.clone();
                    } else {
                        self.playback_sessions.push(view.clone());
                    }
                    self.active_session_id = Some(view.id.clone());
                    self.status_banner = Some(format!(
                        "Playback {} ({}) at {:.1}s.",
                        view.id,
                        view.state,
                        crate::timeline::micros_to_secs(view.playhead_us)
                    ));
                }
                self.last_error = None;
            }
            BackendEvent::PlaybackSessionsLoaded(sessions) => {
                self.playback_sessions = sessions;
            }
            BackendEvent::ServiceEvents(update) => self.apply_service_event_update(update),
            BackendEvent::MeterUpdated(frame) => {
                self.meter = frame;
            }
            BackendEvent::Notice(message) => {
                self.status_banner = Some(message);
            }
            BackendEvent::Error(message) => {
                self.last_error = Some(message);
            }
        }
    }

    fn apply_service_event_update(&mut self, update: EventUpdate) {
        match update {
            EventUpdate::Events {
                events,
                latest_cursor,
            } => {
                if let ConnectionState::Connected { event_cursor, .. } = &mut self.connection {
                    *event_cursor = latest_cursor;
                }
                let mut refresh_recordings = false;
                let mut refresh_stations = false;
                let mut refresh_playback = false;
                for event in events {
                    match event.kind {
                        ServiceEventKind::CaptureChanged | ServiceEventKind::SegmentSealed => {
                            refresh_recordings = true;
                        }
                        ServiceEventKind::DirectoryChanged | ServiceEventKind::SourceChanged => {
                            refresh_stations = true;
                        }
                        ServiceEventKind::PlaybackChanged => {
                            refresh_playback = true;
                        }
                        ServiceEventKind::ServiceStopping => {
                            self.connection = ConnectionState::ServiceStopping;
                        }
                        _ => {}
                    }
                }
                if refresh_recordings {
                    self.pending_commands
                        .push(DesktopCommand::RefreshRecordings);
                }
                if refresh_stations {
                    self.queue_station_search();
                }
                if refresh_playback {
                    self.pending_commands
                        .push(DesktopCommand::RefreshPlaybackSessions);
                }
            }
            EventUpdate::ResyncRequired { .. } => {
                self.connection = ConnectionState::Resyncing;
                self.status_banner = Some(
                    "Event cursor gap or service restart detected; resyncing snapshot.".into(),
                );
                self.queue_refresh_all();
            }
            EventUpdate::Idle { latest_cursor } => {
                if let ConnectionState::Connected { event_cursor, .. } = &mut self.connection {
                    *event_cursor = latest_cursor;
                }
            }
            EventUpdate::ServiceStopping => {
                self.connection = ConnectionState::ServiceStopping;
                self.status_banner =
                    Some("sigy-service is stopping; playback meter reset to silent.".into());
                self.meter = MeterFrame::silent(self.meter.sequence.saturating_add(1));
            }
            EventUpdate::Disconnected(reason) => {
                self.connection = ConnectionState::Disconnected(reason);
                self.meter = MeterFrame::silent(self.meter.sequence.saturating_add(1));
            }
        }
    }
}

fn current_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigy_client::ServiceEvent;

    #[test]
    fn offline_country_and_place_selection_builds_valid_radius_filter() {
        let mut model = DesktopModel::new(
            "desktop-test".into(),
            "/tmp/sigy-test".into(),
            ThemeMode::System,
        );
        assert_ne!(model.country_matches.len(), 0);
        assert_ne!(model.place_matches.len(), 0);

        model.country_query = "Canada".into();
        model.refresh_offline_countries();
        let canada = model
            .country_matches
            .iter()
            .find(|c| c.code == "CA")
            .cloned();
        assert!(canada.is_some());
        model.select_country(canada);
        assert_eq!(model.build_station_filter().country, "CA");

        model.place_query = "Montreal".into();
        model.refresh_offline_places();
        let montreal = model.place_matches.first().cloned();
        assert!(montreal.is_some());
        model.select_place(montreal);
        let filter = model.build_station_filter();
        assert!(filter.near.is_some());
        assert!(filter.validate().is_ok());
        assert_ne!(model.take_commands().len(), 0);
    }

    #[test]
    fn service_events_and_resync_trigger_targeted_refreshes_and_reset_meter_on_stop() {
        let mut model = DesktopModel::new(
            "desktop-test".into(),
            "/tmp/sigy-test".into(),
            ThemeMode::Dark,
        );
        model.connection = ConnectionState::Connected {
            event_cursor: 1,
            service_pid: Some(42),
            uptime_seconds: Some(10),
        };
        model.meter = MeterFrame {
            sequence: 5,
            active: true,
            sample_rate_hz: 48_000,
            channels: 2,
            frames_measured: 2400,
            rms_milli: 400,
            peak_milli: 600,
            left_rms_milli: 400,
            right_rms_milli: 400,
            left_peak_milli: 600,
            right_peak_milli: 600,
            clipped_samples: 0,
        };

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Events {
            events: vec![ServiceEvent {
                cursor: 2,
                kind: ServiceEventKind::SegmentSealed,
                entity_id: Some("rec-1".into()),
                detail: None,
            }],
            latest_cursor: 2,
        }));
        assert_eq!(
            model.take_commands(),
            vec![DesktopCommand::RefreshRecordings]
        );

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::ResyncRequired {
            earliest_cursor: 100,
            latest_cursor: 612,
            trailing_events: Vec::new(),
        }));
        assert_eq!(model.connection, ConnectionState::Resyncing);
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::RefreshAll { .. }]
        ));

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::ServiceStopping));
        assert_eq!(model.connection, ConnectionState::ServiceStopping);
        assert!(!model.meter.active);
        assert_eq!(model.meter.rms_milli, 0);
    }
}
