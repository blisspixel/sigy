use super::{
    Failure, Operation, PROTOCOL_VERSION, RecordingOperation, Response, ServiceView, Snapshot,
    apply_library,
};
use crate::{
    Error, Result,
    library::Library,
    recordings::{self, SealAction, SealReply},
    sources::{
        HttpSource,
        http::{AcquisitionLimits, HttpAcquirer},
    },
    storage::{
        captures::{CaptureJob, CaptureVersion},
        dvr::{Publication, SegmentOpen, SegmentSeal},
        podcast_feeds::EpisodeAdmission,
        schedules::ScheduleLaunch,
    },
};
use std::{
    collections::HashMap,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

mod analysis;
mod click;
mod discovery;
mod listen;
mod monitor;
mod news;
mod planner;
mod playlist;
mod podcast;
mod retained;
mod source_maintenance;
mod task;

pub(super) enum Message {
    RetainedReady {
        id: String,
        generation: u64,
        nonce: String,
    },
    RetainedFinished {
        id: String,
        generation: u64,
        result: Result<crate::recordings::retained::RetainedReadReceipt>,
    },
    AnalysisFinished {
        id: String,
        generation: u32,
        result: Result<crate::processing::VerificationReceipt>,
    },
    RecognitionFinished {
        id: String,
        generation: u32,
        result: Result<crate::recognition::ReapedLocalAsr>,
    },
    TranslationFinished {
        id: String,
        generation: u32,
        result: Result<crate::translation::TranslationOutcome>,
    },
    DirectoryFinished {
        id: String,
        max_pages: u8,
        result: Result<crate::discovery::RefreshBatch>,
    },
    ValidationFinished {
        id: String,
        result: Result<crate::storage::source_maintenance::ValidationSuccess>,
    },
    PlannerStepFinished {
        plan: Box<crate::storage::tasks::planner::ActivePlan>,
        context: Box<crate::task::planner::PlanContext>,
        spec_sha256: String,
        result: Result<crate::execution::ResultEnvelope>,
    },
    PlaylistFinished {
        id: String,
        result: Result<crate::sources::playlist::ResolvedPlaylist>,
    },
    ClickFinished {
        id: String,
        result: Result<String>,
    },
    PodcastFinished {
        id: String,
        result: Result<crate::podcast::FeedCommit>,
    },
    PublisherTextFinished {
        id: String,
        result: Result<crate::storage::podcast_text::TextDocument>,
    },
    NewsFinished {
        source_id: String,
        result: Result<crate::storage::news_items::NewsRefreshCommit>,
    },
    NewsTranslationFinished {
        source_id: String,
        item_id: String,
        result: Result<crate::storage::news_items::NewsItemTranslationInput>,
    },
    Schedules,
    ListenReady {
        id: String,
        nonce: String,
        format: String,
    },
    ListenFinished {
        id: String,
        result: Result<String>,
    },
    Sweep,
    Request {
        operation: Operation,
        reply: oneshot::Sender<Response>,
    },
    Finished {
        id: String,
        generation: i64,
        result: Result<Publication>,
    },
    Segment {
        token: CaptureVersion,
        action: SealAction,
        reply: oneshot::Sender<Result<SealReply>>,
    },
    Shutdown,
}

struct Worker {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct AbortTask(tokio::task::AbortHandle);
impl Drop for AbortTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct LiveListen {
    worker: Worker,
    pipe_nonce: Option<String>,
    format: Option<String>,
}

struct Actor {
    library: Library,
    runtime: tokio::runtime::Handle,
    sender: mpsc::WeakSender<Message>,
    workers: HashMap<String, Worker>,
    directory_worker: Option<Worker>,
    playlist_worker: Option<Worker>,
    click_worker: Option<Worker>,
    podcast_worker: Option<Worker>,
    text_worker: Option<Worker>,
    news_worker: Option<Worker>,
    news_translation_worker: Option<Worker>,
    validation_worker: Option<Worker>,
    planner_worker: Option<(String, Worker)>,
    diagnostics: crate::diagnostics::DiagnosticSink,
    pool: analysis::Pool,
    listen_workers: HashMap<String, LiveListen>,
    retained_workers: HashMap<String, retained::LiveRetained>,
    playback: super::playback::PlaySessions,
    events: super::events::EventHub,
    acquirer: HttpAcquirer,
    /// Earliest time of the next monitor pass.
    next_monitor_pass_ms: i64,
    /// Last task visited by the bounded publication pass, not execution authority.
    task_cursor: Option<String>,
    /// Bounded task processing pass position and interval, not execution authority.
    task_processing: task::ProcessingPass,
    /// Monotonic clock for completed-slot deadlines. Production does not advance it.
    settlement_clock: analysis::settlement::SettlementClock,
    /// Permanent recognizer evidence failures that also failed durable catalog recording.
    unrecorded_evidence_failures:
        std::collections::BTreeMap<String, crate::storage::languages::RecognitionEvidenceFailure>,
    /// Replaces the next finish call in tests. Production always uses the catalog.
    #[cfg(test)]
    settlement_override: Option<analysis::settlement::SettlementOverride>,
    /// Replaces the next recognizer language-evidence write in tests.
    #[cfg(test)]
    evidence_override: Option<analysis::settlement::SettlementOverride>,
    /// Replaces durable fallback writes when testing permanently unwritable catalogs.
    #[cfg(test)]
    evidence_fallback_override: Option<analysis::settlement::SettlementOverride>,
    #[cfg(test)]
    pub(crate) settlement_rendezvous: Option<analysis::settlement::SettlementRendezvous>,
    /// Finish calls served by `settlement_override`, not real catalog commits.
    #[cfg(test)]
    settlement_attempts: u32,
    /// Evidence write calls served by `evidence_override`, not real catalog commits.
    #[cfg(test)]
    evidence_attempts: u32,
}

impl Actor {
    fn apply(&mut self, operation: Operation) -> Result<Snapshot> {
        let mut created = None;
        let operation = match operation {
            Operation::Retained { command } => return self.apply_retained(command),
            Operation::Analysis { command } => self.analysis(command)?,
            Operation::Radio {
                command:
                    super::DirectoryOperation::Refresh { .. } | super::DirectoryOperation::Click { .. },
            }
            | Operation::Playlist {
                command: super::PlaylistOperation::Resolve { .. },
            }
            | Operation::SourceMaintenance {
                command: super::SourceMaintenanceOperation::Validate { .. },
            }
            | Operation::Podcast {
                command:
                    super::PodcastOperation::Refresh { .. }
                    | super::PodcastOperation::Download { .. }
                    | super::PodcastOperation::Text { .. },
            }
            | Operation::News {
                command:
                    super::NewsOperation::Refresh { .. } | super::NewsOperation::TranslateItem { .. },
            } => self.stage_network_operation(operation)?,
            Operation::Record { command }
                if matches!(
                    command,
                    RecordingOperation::Start { .. } | RecordingOperation::Hls { .. }
                ) =>
            {
                self.launch_recording(RecordingLaunch::from_command(command)?)?
            }
            Operation::Record {
                command: RecordingOperation::Stop { id },
            } => self.finish_record(id, false)?,
            Operation::Record {
                command: RecordingOperation::Pause { id },
            } => self.finish_record(id, true)?,
            Operation::Listen {
                command: super::ListenOperation::Start { id, revision_id },
            } => {
                created = Some(self.start_listen(&id, &revision_id)?);
                Operation::Listen {
                    command: super::ListenOperation::Status { id },
                }
            }
            Operation::Listen {
                command: super::ListenOperation::Stop { id },
            } => {
                self.stop_listen(&id)?;
                Operation::Listen {
                    command: super::ListenOperation::Status { id },
                }
            }
            Operation::Task { command }
                if matches!(
                    command,
                    super::TaskOperation::Plan { .. } | super::TaskOperation::CancelPlan { .. }
                ) =>
            {
                self.stage_planner(command)?
            }
            Operation::Diagnostics { command } => return self.apply_diagnostics(command),
            Operation::Events {
                since_cursor,
                expected_epoch,
                max_events,
                ..
            } => return self.apply_events(since_cursor, expected_epoch, max_events),
            Operation::Playback { command } => return self.playback(command),
            Operation::Schedule { command }
                if matches!(
                    command,
                    super::ScheduleOperation::Create { .. }
                        | super::ScheduleOperation::Revise { .. }
                ) =>
            {
                return self.apply_schedule(&command);
            }
            other => other,
        };
        self.finish_snapshot(operation, created)
    }

    fn stage_network_operation(&mut self, operation: Operation) -> Result<Operation> {
        match operation {
            Operation::Radio {
                command: super::DirectoryOperation::Refresh { id, request },
            } => {
                self.start_directory(&id, request)?;
                Ok(Operation::Radio {
                    command: super::DirectoryOperation::RefreshStatus { id },
                })
            }
            Operation::Radio {
                command: super::DirectoryOperation::Click { id, request },
            } => {
                self.start_click(&id, request)?;
                Ok(Operation::Radio {
                    command: super::DirectoryOperation::ClickStatus { id },
                })
            }
            Operation::Playlist {
                command: super::PlaylistOperation::Resolve { id, revision_id },
            } => {
                self.start_playlist(&id, &revision_id)?;
                Ok(Operation::Playlist {
                    command: super::PlaylistOperation::Status { id },
                })
            }
            Operation::SourceMaintenance {
                command:
                    super::SourceMaintenanceOperation::Validate {
                        id,
                        revision_id,
                        max_bytes,
                        max_ms,
                        decode_check,
                    },
            } => {
                self.start_source_validation(&id, &revision_id, max_bytes, max_ms, decode_check)?;
                Ok(Operation::SourceMaintenance {
                    command: super::SourceMaintenanceOperation::ValidationStatus { id },
                })
            }
            Operation::Podcast { command } => self.stage_podcast(command),
            Operation::News {
                command: super::NewsOperation::Refresh { id, force },
            } => {
                self.start_news_refresh(&id, force)?;
                Ok(Operation::News {
                    command: super::NewsOperation::ShowSource { id },
                })
            }
            Operation::News {
                command:
                    super::NewsOperation::TranslateItem {
                        source_id,
                        item_id,
                        revision,
                        profile,
                        target,
                    },
            } => {
                let item_rev =
                    self.start_news_translation(&source_id, &item_id, revision, &profile, &target)?;
                Ok(Operation::News {
                    command: super::NewsOperation::ListTranslations {
                        source_id,
                        item_id,
                        revision: Some(item_rev),
                    },
                })
            }
            other => Ok(other),
        }
    }

    fn stage_planner(&mut self, command: super::TaskOperation) -> Result<Operation> {
        match command {
            super::TaskOperation::Plan {
                id,
                task_id,
                request_id,
                spec,
            } => {
                self.start_task_plan(&id, &task_id, &request_id, &spec)?;
                Ok(Operation::Task {
                    command: super::TaskOperation::PlanStatus { id },
                })
            }
            super::TaskOperation::CancelPlan { id } => {
                self.cancel_task_plan_live(&id)?;
                Ok(Operation::Task {
                    command: super::TaskOperation::PlanStatus { id },
                })
            }
            other => Ok(Operation::Task { command: other }),
        }
    }

    fn apply_diagnostics(&mut self, command: super::DiagnosticsOperation) -> Result<Snapshot> {
        let mut snapshot = super::diagnostics::apply(
            self.library.store(),
            Some(self.library.directory()),
            command,
            self.diagnostics.dropped_events(),
            self.diagnostics.last_write_fault(),
        )?;
        self.apply_capture_dispatch(&mut snapshot)?;
        Ok(snapshot)
    }

    fn finish_snapshot(&mut self, operation: Operation, created: Option<bool>) -> Result<Snapshot> {
        let mut snapshot = apply_library(&mut self.library, operation)?;
        if let Some(super::TaskPage::Withdrawal {
            withdrawal: Some(view),
        }) = snapshot.task.as_deref()
        {
            self.signal_task_withdrawal(view);
        }
        if let Some(listen) = snapshot.listen.as_mut() {
            if let Some(created) = created {
                listen.newly_started = Some(created);
            }
            if created != Some(false) {
                self.attach_listen(listen);
            }
        }
        if let Some(doctor) = snapshot.doctor.as_mut() {
            if !self.unrecorded_evidence_failures.is_empty() {
                let failures: Vec<_> = self
                    .unrecorded_evidence_failures
                    .values()
                    .cloned()
                    .collect();
                super::doctor::note_unrecorded_evidence_failures(doctor, &failures);
            }
            super::doctor::note_diagnostics_runtime(
                doctor,
                self.library.directory(),
                self.diagnostics.dropped_events(),
                self.diagnostics.last_write_fault(),
            );
        }
        self.apply_capture_dispatch(&mut snapshot)?;
        Ok(snapshot)
    }

    pub(super) fn apply_capture_dispatch(&self, snapshot: &mut Snapshot) -> Result<()> {
        let decoder = self.library.store().dvr_status()?.decoder;
        let containment_ok = recordings::audio::NativeAudioGroup::for_decoder().is_ok();
        let (available, reason) =
            super::capture_dispatch_status(true, decoder.as_deref(), containment_ok);
        snapshot.captures.dispatch_available = available;
        snapshot.captures.dispatch_unavailable_reason = reason;
        Ok(())
    }

    fn apply_events(
        &mut self,
        since_cursor: u64,
        expected_epoch: Option<u64>,
        max_events: Option<u16>,
    ) -> Result<Snapshot> {
        let batch = self.events.read_since(
            since_cursor,
            expected_epoch,
            max_events.unwrap_or(super::MAX_EVENT_BATCH),
        );
        let mut snapshot = apply_library(&mut self.library, Operation::Status {})?;
        snapshot.event_cursor = Some(batch.latest_cursor);
        snapshot.event_epoch = Some(batch.instance_epoch);
        snapshot.events = Some(batch);
        self.apply_capture_dispatch(&mut snapshot)?;
        Ok(snapshot)
    }

    fn playback(&mut self, command: super::PlaybackOperation) -> Result<Snapshot> {
        use super::{events::ServiceEventKind, playback::PlaybackOperation};
        match command {
            PlaybackOperation::List { client_id } => {
                let sessions = self.playback.list(client_id.as_deref())?;
                let mut views = Vec::with_capacity(sessions.len());
                for session in sessions {
                    if let Ok(record) = self.library.store().recording(&session.recording) {
                        let refreshed = self.playback.refresh(&session.id, &record)?;
                        views.push(super::playback::describe(&refreshed, &record));
                    }
                }
                let mut snapshot = apply_library(&mut self.library, Operation::Status {})?;
                snapshot.playback_sessions = Some(views);
                self.apply_capture_dispatch(&mut snapshot)?;
                Ok(snapshot)
            }
            PlaybackOperation::DetachClient { client_id } => {
                let detached = self.playback.close_client(&client_id)?;
                if !detached.is_empty() {
                    self.events.emit(
                        ServiceEventKind::PlaybackChanged,
                        Some(&client_id),
                        Some("detach_client"),
                    );
                }
                let mut snapshot = apply_library(&mut self.library, Operation::Status {})?;
                snapshot.playback_sessions = Some(Vec::new());
                self.apply_capture_dispatch(&mut snapshot)?;
                Ok(snapshot)
            }
            other => self.playback_single(other),
        }
    }

    fn playback_single(&mut self, command: super::PlaybackOperation) -> Result<Snapshot> {
        use super::{events::ServiceEventKind, playback::PlaybackOperation};
        let (id, changed) = match command {
            PlaybackOperation::Attach {
                id,
                recording_id,
                client_id,
            } => {
                let record = self.library.store().recording(&recording_id)?;
                let playhead = crate::recordings::live_edge(&record.intervals)
                    .ok_or(Error::InvalidInput("no published segment"))?;
                self.playback
                    .open(&id, &recording_id, playhead, client_id.as_deref())?;
                self.playback.park(&id, playhead, client_id.as_deref())?;
                (id, Some("attach"))
            }
            PlaybackOperation::Pause { id, client_id } => {
                // Playback pause does not signal the capture worker.
                self.playback.pause(&id, client_id.as_deref())?;
                (id, Some("pause"))
            }
            PlaybackOperation::Seek {
                id,
                seek_us,
                client_id,
            } => {
                let recording_id = self.playback_recording(&id)?;
                let record = self.library.store().recording(&recording_id)?;
                self.playback
                    .seek(&id, &record, seek_us, client_id.as_deref())?;
                (id, Some("seek"))
            }
            PlaybackOperation::Live { id, client_id } => {
                let recording_id = self.playback_recording(&id)?;
                let record = self.library.store().recording(&recording_id)?;
                let live = crate::recordings::live_edge(&record.intervals)
                    .ok_or(Error::InvalidInput("no published segment"))?;
                if record.state != "running" {
                    return Err(Error::InvalidInput("capture is not running"));
                }
                self.playback.park(&id, live, client_id.as_deref())?;
                (id, Some("live"))
            }
            PlaybackOperation::Show { id } => (id, None),
            PlaybackOperation::Detach { id, client_id } => {
                let removed = self.playback.close(&id, client_id.as_deref())?;
                self.events
                    .emit(ServiceEventKind::PlaybackChanged, Some(&id), Some("detach"));
                let mut snapshot = apply_library(&mut self.library, Operation::Status {})?;
                snapshot.playback = Some(super::PlaybackView {
                    id,
                    recording_id: String::new(),
                    client_id: removed.client_id,
                    state: "closed".into(),
                    playhead_us: 0,
                    live_us: None,
                    earliest_us: None,
                    open_tail: false,
                });
                self.apply_capture_dispatch(&mut snapshot)?;
                return Ok(snapshot);
            }
            PlaybackOperation::List { .. } | PlaybackOperation::DetachClient { .. } => {
                return Err(Error::InvalidInput(
                    "unexpected playback collection command",
                ));
            }
        };
        if let Some(action) = changed {
            self.events
                .emit(ServiceEventKind::PlaybackChanged, Some(&id), Some(action));
        }
        let recording_id = self.playback_recording(&id)?;
        let record = self.library.store().recording(&recording_id)?;
        let session = self.playback.refresh(&id, &record)?;
        let view = super::playback::describe(&session, &record);
        let mut snapshot = apply_library(&mut self.library, Operation::Status {})?;
        snapshot.playback = Some(view);
        self.apply_capture_dispatch(&mut snapshot)?;
        Ok(snapshot)
    }

    fn playback_recording(&self, id: &str) -> Result<String> {
        self.playback
            .recording_id(id)
            .map(str::to_owned)
            .ok_or(Error::NotFound)
    }

    fn stage_podcast(&mut self, command: super::PodcastOperation) -> Result<Operation> {
        match command {
            super::PodcastOperation::Refresh {
                id,
                subscription_id,
            } => {
                self.start_podcast_refresh(&id, &subscription_id)?;
                Ok(Operation::Podcast {
                    command: super::PodcastOperation::RefreshStatus { id },
                })
            }
            super::PodcastOperation::Download {
                id,
                subscription_id,
                episode_id,
                revision_id,
            } => {
                self.start_episode(&id, &subscription_id, &episode_id, &revision_id)?;
                Ok(Operation::Record {
                    command: RecordingOperation::Show { id },
                })
            }
            super::PodcastOperation::Text {
                id,
                subscription_id,
                episode_id,
                kind,
                index,
            } => {
                self.start_publisher_text(&id, &subscription_id, &episode_id, &kind, index)?;
                Ok(Operation::Podcast {
                    command: super::PodcastOperation::TextShow { id },
                })
            }
            _ => Err(Error::InvalidInput("podcast command")),
        }
    }

    fn launch_recording(&mut self, request: RecordingLaunch) -> Result<Operation> {
        let id = request.id.clone();
        self.start(request)?;
        Ok(Operation::Record {
            command: RecordingOperation::Show { id },
        })
    }

    fn start(&mut self, request: RecordingLaunch) -> Result<()> {
        let RecordingLaunch {
            id,
            source_revision,
            seconds,
            maximum_bytes: maximum,
            retention,
            transport,
            icy,
        } = request;
        let source = self
            .library
            .store()
            .source(&source_revision)?
            .ok_or(Error::NotFound)?
            .source;
        if match self.library.store().recording(&id) {
            Ok(_) => true,
            Err(Error::NotFound) => false,
            Err(error) => return Err(error),
        } {
            self.library.store_mut().admit_recording(
                &id,
                &source_revision,
                seconds,
                maximum,
                retention,
                icy,
            )?;
            return Ok(());
        }
        let decoder = self.decoder()?;
        let limits = recordings::limits(maximum, seconds)?;
        let mut admitted = self.library.store_mut().admit_recording(
            &id,
            &source_revision,
            seconds,
            maximum,
            retention,
            icy,
        );
        if matches!(admitted, Err(Error::StorageQuota)) {
            self.reclaim(maximum)?;
            admitted = self.library.store_mut().admit_recording(
                &id,
                &source_revision,
                seconds,
                maximum,
                retention,
                icy,
            );
        }
        let Some(job) = admitted? else {
            return Ok(());
        };
        self.spawn_recording(
            &job,
            SpawnedCapture {
                id,
                source,
                limits,
                decoder,
                transport,
                icy,
            },
        )
    }

    fn start_episode(
        &mut self,
        id: &str,
        subscription_id: &str,
        episode_id: &str,
        revision_id: &str,
    ) -> Result<()> {
        if match self.library.store().recording(id) {
            Ok(_) => true,
            Err(Error::NotFound) => false,
            Err(error) => return Err(error),
        } {
            return match self.library.store_mut().begin_episode_download(
                id,
                subscription_id,
                episode_id,
                revision_id,
            )? {
                EpisodeAdmission::Replay => Ok(()),
                EpisodeAdmission::Started(_) => Err(Error::PodcastIntegrity),
            };
        }
        let decoder = self.decoder()?;
        let mut admission = self.library.store_mut().begin_episode_download(
            id,
            subscription_id,
            episode_id,
            revision_id,
        );
        if matches!(admission, Err(Error::StorageQuota)) {
            self.reclaim(crate::sources::http::EPISODE_BODY_BYTES)?;
            admission = self.library.store_mut().begin_episode_download(
                id,
                subscription_id,
                episode_id,
                revision_id,
            );
        }
        let job = match admission? {
            EpisodeAdmission::Replay => return Ok(()),
            EpisodeAdmission::Started(job) => job,
        };
        let source = self
            .library
            .store()
            .source(revision_id)?
            .ok_or(Error::NotFound)?
            .source;
        self.spawn_recording(
            &job,
            SpawnedCapture {
                id: id.to_owned(),
                source,
                limits: AcquisitionLimits::episode(),
                decoder,
                transport: recordings::CaptureTransport::Direct,
                icy: false,
            },
        )
    }

    fn decoder(&self) -> Result<String> {
        let path = self
            .library
            .store()
            .dvr_status()?
            .decoder
            .ok_or(Error::InvalidInput(
                "DVR decoder is not configured. Use dvr set-decoder",
            ))?;
        if !super::doctor::decoder_is_file(&path) {
            return Err(Error::InvalidInput(
                "DVR decoder is not a file. Use dvr set-decoder",
            ));
        }
        let _group = recordings::audio::NativeAudioGroup::for_decoder()?;
        Ok(path)
    }

    fn finish_record(&mut self, id: String, pause: bool) -> Result<Operation> {
        self.library.store().recording(&id)?;
        if let Some(worker) = self.workers.get(&id) {
            worker.stop.send_replace(true);
        }
        if pause {
            self.library.store_mut().pause_capture(&id)?;
        }
        Ok(Operation::Record {
            command: RecordingOperation::Show { id },
        })
    }

    fn apply_schedule(&mut self, command: &super::ScheduleOperation) -> Result<Snapshot> {
        let id = schedule_id(command);
        let mut snapshot = apply_library(
            &mut self.library,
            Operation::Schedule {
                command: command.clone(),
            },
        )?;
        let created = snapshot
            .schedule
            .as_ref()
            .and_then(|page| page.newly_created);
        self.reconcile_schedules()?;
        if let Some(id) = id {
            let mut page = super::schedule::show(self.library.store(), &id)?;
            page.newly_created = created;
            snapshot.schedule = Some(page);
        }
        if let Some(doctor) = snapshot.doctor.as_mut() {
            if !self.unrecorded_evidence_failures.is_empty() {
                let failures: Vec<_> = self
                    .unrecorded_evidence_failures
                    .values()
                    .cloned()
                    .collect();
                super::doctor::note_unrecorded_evidence_failures(doctor, &failures);
            }
            super::doctor::note_diagnostics_runtime(
                doctor,
                self.library.directory(),
                self.diagnostics.dropped_events(),
                self.diagnostics.last_write_fault(),
            );
        }
        self.apply_capture_dispatch(&mut snapshot)?;
        Ok(snapshot)
    }

    fn reconcile_schedules(&mut self) -> Result<()> {
        let now = crate::storage::now_ms()?;
        let admit = self.decoder().is_ok();
        let batch = self
            .library
            .store_mut()
            .reconcile_schedules_at(now, admit)?;
        let quota_exhausted = batch.quota_exhausted;
        self.spawn_schedule_launches(batch.launches)?;
        if quota_exhausted && admit {
            self.reclaim(crate::sources::http::MAXIMUM_BODY_BYTES)?;
            let retry = self.library.store_mut().reconcile_schedules_at(now, true)?;
            self.spawn_schedule_launches(retry.launches)?;
        }
        Ok(())
    }

    fn spawn_schedule_launches(&mut self, launches: Vec<ScheduleLaunch>) -> Result<()> {
        let mut failure = None;
        for launch in launches {
            if let Err(error) = self.spawn_scheduled(&launch)
                && let Err(settlement) = self.settle_schedule_failure(&launch, &error)
                && failure.is_none()
            {
                failure = Some(settlement);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn settle_schedule_failure(&mut self, launch: &ScheduleLaunch, error: &Error) -> Result<()> {
        let expected = &launch.job.version;
        let store = self.library.store_mut();
        let current = store.capture(expected.id())?.ok_or(Error::NotFound)?;
        if current.version == *expected {
            return store.fail_recording(expected, error);
        }
        if current.state == sigy_core::capture::CaptureState::Failed
            && current.plan == launch.job.plan
            && current.version.generation() == expected.generation()
            && expected.revision().checked_add(1) == Some(current.version.revision())
        {
            let history = store.capture_history(expected.id(), Some(expected.revision()), 1)?;
            if history.first().is_some_and(|receipt| {
                receipt.event == Some(sigy_core::capture::CaptureEvent::Fail)
                    && receipt.previous_state == Some(launch.job.state)
                    && receipt.state == current.state
                    && receipt.generation == expected.generation()
                    && receipt.revision == current.version.revision()
                    && receipt.recorded_ms == current.updated_ms
                    && receipt.reason == "acquisition_or_decode_failed"
            }) {
                return Ok(());
            }
        }
        Err(Error::StaleCapture)
    }

    /// A local due check. It fetches only when a saved directory slot is due.
    fn reconcile_directory(&mut self) -> Result<()> {
        let now = crate::storage::now_ms()?;
        let Some(due) = self.library.store().due_directory_policy(now)? else {
            return Ok(());
        };
        match self.start_directory_pages(&due.id, due.request, due.max_pages) {
            Ok(())
            | Err(
                Error::DirectoryRefreshRate
                | Error::InvalidInput("directory refresh capacity reached"),
            ) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn spawn_scheduled(&mut self, launch: &ScheduleLaunch) -> Result<()> {
        let source = self
            .library
            .store()
            .source(&launch.source_revision)?
            .ok_or(Error::NotFound)?
            .source;
        let decoder = self.decoder()?;
        let limits =
            crate::sources::http::AcquisitionLimits::new(launch.maximum_bytes, launch.remaining)?;
        self.spawn_recording(
            &launch.job,
            SpawnedCapture {
                id: launch.job.version.id().to_owned(),
                source,
                limits,
                decoder,
                transport: recordings::CaptureTransport::Direct,
                icy: false,
            },
        )
    }

    fn spawn_recording(&mut self, job: &CaptureJob, capture: SpawnedCapture) -> Result<()> {
        let SpawnedCapture {
            id,
            source,
            limits,
            decoder,
            transport,
            icy,
        } = capture;
        let setup = (|| {
            recordings::check_free_space(&self.library)?;
            let record = self.library.store().recording(&id)?;
            let directory = self.library.directory().to_owned();
            recordings::checked_directory(&directory, true)?;
            Ok((record.object_key, directory))
        })();
        let (key, directory) = match setup {
            Ok(prepared) => prepared,
            Err(error) => {
                self.library
                    .store_mut()
                    .fail_recording(&job.version, &error)?;
                return Err(error);
            }
        };
        let generation = job.version.generation();
        let token = job.version.clone();
        let acquirer = self.acquirer.clone();
        let catalog = self.sender.upgrade().ok_or(Error::ServiceStopped)?;
        let worker_id = id.clone();
        let worker = self.spawn_worker(
            move |signal| {
                let catalog = catalog.clone();
                recordings::capture(
                    recordings::CaptureRequest {
                        directory,
                        key,
                        source,
                        limits,
                        decoder,
                        acquirer,
                        transport,
                        icy,
                        token,
                    },
                    signal,
                    move |token, action| {
                        let catalog = catalog.clone();
                        async move { segment_reply(&catalog, token, action).await }
                    },
                )
            },
            move |result| Message::Finished {
                id: worker_id,
                generation,
                result,
            },
        )?;
        self.workers.insert(id, worker);
        Ok(())
    }

    fn spawn_worker<T, F>(
        &self,
        work: impl FnOnce(watch::Receiver<bool>) -> F + Send + 'static,
        finished: impl FnOnce(Result<T>) -> Message + Send + 'static,
    ) -> Result<Worker>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        let sender = self.sender.upgrade().ok_or(Error::ServiceStopped)?;
        let (stop, signal) = watch::channel(false);
        let ownership = self.library.hold_ownership();
        let inner = self.runtime.spawn(async move {
            let _ownership = ownership;
            work(signal).await
        });
        let task = self.runtime.spawn(async move {
            let guard = AbortTask(inner.abort_handle());
            let result = inner
                .await
                .unwrap_or(Err(Error::Acquisition("service worker failed")));
            drop(guard);
            let _ = sender.send(finished(result)).await;
        });
        Ok(Worker { stop, task })
    }

    fn reclaim(&mut self, requested: u64) -> Result<()> {
        if requested > self.library.store().dvr_status()?.quota_bytes {
            return Err(Error::StorageQuota);
        }
        loop {
            if self.library.store().dvr_status()?.available_bytes >= requested {
                return Ok(());
            }
            if recordings::release_segments(&mut self.library, true)?
                && self.library.store().dvr_status()?.available_bytes >= requested
            {
                return Ok(());
            }
            let candidates = self.library.store().prune_candidates(true)?;
            if candidates.is_empty() {
                return Err(Error::StorageQuota);
            }
            for id in candidates {
                recordings::delete(&mut self.library, &id, true)?;
                if self.library.store().dvr_status()?.available_bytes >= requested {
                    return Ok(());
                }
            }
        }
    }

    fn apply_segment(&mut self, token: &CaptureVersion, action: SealAction) -> Result<SealReply> {
        if matches!(action, SealAction::Open) {
            // Re-check configured free-space threshold before opening each new segment (S-07).
            recordings::check_free_space(&self.library)?;
        }
        let store = self.library.store_mut();
        match action {
            SealAction::Connected => Ok(SealReply::Ready(store.connect_recording(token)?)),
            SealAction::Open => match store.open_segment(token)? {
                SegmentOpen::Opened {
                    version,
                    object_key,
                    ceiling,
                    ordinal,
                } => Ok(SealReply::Opened {
                    version,
                    object_key,
                    ceiling,
                    ordinal,
                }),
                SegmentOpen::BudgetHeld => Ok(SealReply::BudgetHeld),
            },
            SealAction::ReleaseOpen => Ok(SealReply::Ready(store.release_open_segment(token)?)),
            SealAction::Renew => Ok(SealReply::Ready(store.renew_segment_lease(token)?)),
            SealAction::Seal {
                bytes,
                sha256,
                format,
                decoded_microseconds,
            } => {
                let version = store.seal_segment(
                    token,
                    &SegmentSeal {
                        bytes,
                        sha256,
                        format,
                        decoded_microseconds,
                    },
                )?;
                Ok(SealReply::Ready(version))
            }
        }
    }

    fn finish(&mut self, id: &str, generation: i64, result: Result<Publication>) -> Result<()> {
        self.workers.remove(id);
        let job = self.library.store().capture(id)?.ok_or(Error::NotFound)?;
        if job.version.generation() != generation {
            return Err(Error::StaleCapture);
        }
        match result {
            Ok(publication) => self
                .library
                .store_mut()
                .publish_recording(&job.version, &publication)?,
            Err(error) => {
                // Failed bytes retain their reservation and are not offered for playback.
                self.library
                    .store_mut()
                    .fail_recording(&job.version, &error)?;
            }
        }
        self.schedule()
    }

    fn stop(&mut self) {
        self.stop_retained();
        self.pool.stop();
        if let Some(worker) = &self.directory_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.playlist_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.click_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.podcast_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.text_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.news_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.news_translation_worker {
            worker.stop.send_replace(true);
        }
        if let Some(worker) = &self.validation_worker {
            worker.stop.send_replace(true);
        }
        if let Some((_, worker)) = &self.planner_worker {
            worker.stop.send_replace(true);
        }
        for session in self.listen_workers.values() {
            session.worker.stop.send_replace(true);
        }
        for worker in self.workers.values() {
            worker.stop.send_replace(true);
        }
    }

    fn idle(&self) -> bool {
        self.workers.is_empty()
            && self.listen_workers.is_empty()
            && self.retained_workers.is_empty()
            && self.directory_worker.is_none()
            && self.playlist_worker.is_none()
            && self.click_worker.is_none()
            && self.podcast_worker.is_none()
            && self.text_worker.is_none()
            && self.news_worker.is_none()
            && self.news_translation_worker.is_none()
            && self.validation_worker.is_none()
            && self.planner_worker.is_none()
            && self.pool.is_empty()
    }
}

fn mark_failed(
    actor: &mut Actor,
    stopping: &watch::Sender<bool>,
    stopped: &mut bool,
    failed: bool,
) {
    if failed {
        *stopped = true;
        actor.stop();
        stopping.send_replace(true);
    }
}

pub(super) fn spawn(
    library: Library,
    stopping: watch::Sender<bool>,
) -> Result<(
    mpsc::Sender<Message>,
    tokio::sync::broadcast::Sender<u64>,
    thread::JoinHandle<()>,
)> {
    let (sender, mut receiver) = mpsc::channel::<Message>(super::MAX_CLIENTS);
    let (events, event_notify) = super::events::EventHub::new();
    let diagnostics_dir = library.directory().to_path_buf();
    let mut actor = Actor {
        library,
        runtime: tokio::runtime::Handle::current(),
        sender: sender.downgrade(),
        workers: HashMap::new(),
        directory_worker: None,
        playlist_worker: None,
        click_worker: None,
        podcast_worker: None,
        text_worker: None,
        news_worker: None,
        news_translation_worker: None,
        validation_worker: None,
        planner_worker: None,
        diagnostics: crate::diagnostics::DiagnosticSink::new(diagnostics_dir),
        pool: analysis::Pool::new(crate::storage::job_pool::lease_owner(
            crate::storage::now_ms()?,
        )),
        listen_workers: HashMap::new(),
        retained_workers: HashMap::new(),
        playback: super::playback::PlaySessions::default(),
        events,
        acquirer: HttpAcquirer::default(),
        next_monitor_pass_ms: 0,
        task_cursor: None,
        task_processing: task::ProcessingPass::default(),
        settlement_clock: analysis::settlement::SettlementClock::system(),
        unrecorded_evidence_failures: std::collections::BTreeMap::new(),
        #[cfg(test)]
        settlement_override: None,
        #[cfg(test)]
        evidence_override: None,
        #[cfg(test)]
        evidence_fallback_override: None,
        #[cfg(test)]
        settlement_rendezvous: None,
        #[cfg(test)]
        settlement_attempts: 0,
        #[cfg(test)]
        evidence_attempts: 0,
    };
    let thread = thread::Builder::new()
        .name("sigy-catalog".into())
        .spawn(move || {
            let started = Instant::now();
            let mut stopped = false;
            let mut shutdown = false;
            if actor.restore_completion_holds().is_err()
                || actor.reconcile_schedules().is_err()
                || actor.reconcile_directory().is_err()
                || actor.schedule().is_err()
                || actor.reconcile_tasks().is_err()
            {
                stopped = true;
                actor.stop();
                let _ = stopping.send_replace(true);
            }
            while poll_catalog(
                &mut actor,
                &mut receiver,
                &stopping,
                &mut stopped,
                &mut shutdown,
                started,
            ) {}
        })?;
    Ok((sender, event_notify, thread))
}

fn dispatch(
    actor: &mut Actor,
    message: Message,
    stopping: &watch::Sender<bool>,
    stopped: &mut bool,
    shutdown: &mut bool,
    started: Instant,
) {
    match message {
        Message::Sweep => {
            let failed = !*stopped && recordings::prune(&mut actor.library).is_err();
            mark_failed(actor, stopping, stopped, failed);
        }
        Message::Schedules => {
            let failed = reconcile_scheduled_work(actor, *stopped).is_err();
            mark_failed(actor, stopping, stopped, failed);
        }
        Message::Shutdown => {
            *stopped = true;
            *shutdown = true;
            actor.stop();
        }
        Message::Segment {
            token,
            action,
            reply,
        } => {
            let outcome = actor.apply_segment(&token, action);
            if outcome.is_ok() {
                actor.events.emit(
                    super::events::ServiceEventKind::SegmentSealed,
                    Some(token.id()),
                    None,
                );
            }
            let _ = reply.send(outcome);
        }
        Message::Request { operation, reply } => {
            answer(actor, operation, reply, stopping, stopped, started);
        }
        worker_event => {
            let failed = dispatch_worker_event(actor, worker_event);
            mark_failed(actor, stopping, stopped, failed);
        }
    }
}

fn emit_if_ok(
    events: &mut super::events::EventHub,
    ok: bool,
    kind: super::events::ServiceEventKind,
    entity_id: &str,
    detail: &str,
) -> bool {
    if ok {
        events.emit(kind, Some(entity_id), Some(detail));
        false
    } else {
        true
    }
}

fn dispatch_worker_event(actor: &mut Actor, message: Message) -> bool {
    use super::events::ServiceEventKind;
    match message {
        Message::RetainedReady {
            id,
            generation,
            nonce,
        } => {
            let ok = actor.ready_retained(&id, generation, nonce).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::RetainedChanged,
                &id,
                "ready",
            )
        }
        Message::RetainedFinished {
            id,
            generation,
            result,
        } => {
            let ok = actor.finish_retained(&id, generation, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::RetainedChanged,
                &id,
                "finished",
            )
        }
        Message::DirectoryFinished {
            id,
            max_pages,
            result,
        } => {
            let ok = actor.finish_directory(&id, max_pages, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::DirectoryChanged,
                &id,
                "refresh",
            )
        }
        Message::ValidationFinished { id, result } => {
            let ok = actor.finish_source_validation(&id, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::SourceChanged,
                &id,
                "validated",
            )
        }
        Message::PlaylistFinished { id, result } => actor.finish_playlist(&id, result).is_err(),
        Message::ClickFinished { id, result } => actor.finish_click(&id, result).is_err(),
        Message::PodcastFinished { id, result } => actor.finish_podcast(&id, result).is_err(),
        Message::PublisherTextFinished { id, result } => {
            actor.finish_publisher_text(&id, result).is_err()
        }
        Message::ListenReady { id, nonce, format } => {
            actor.ready_listen(&id, nonce, format);
            actor
                .events
                .emit(ServiceEventKind::ListenChanged, Some(&id), Some("ready"));
            false
        }
        Message::ListenFinished { id, result } => {
            let ok = actor.finish_listen(&id, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::ListenChanged,
                &id,
                "finished",
            )
        }
        Message::Finished {
            id,
            generation,
            result,
        } => {
            let ok = actor.finish(&id, generation, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::CaptureChanged,
                &id,
                "finished",
            )
        }
        other => dispatch_analysis_worker_event(actor, other),
    }
}

fn dispatch_analysis_worker_event(actor: &mut Actor, message: Message) -> bool {
    use super::events::ServiceEventKind;
    match message {
        Message::AnalysisFinished {
            id,
            generation,
            result,
        } => {
            let ok = actor.finish_verification(&id, generation, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::AnalysisChanged,
                &id,
                "verification",
            )
        }
        Message::RecognitionFinished {
            id,
            generation,
            result,
        } => {
            let ok = actor.finish_recognition(&id, generation, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::AnalysisChanged,
                &id,
                "recognition",
            )
        }
        Message::TranslationFinished {
            id,
            generation,
            result,
        } => {
            let ok = actor.finish_translation(&id, generation, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::AnalysisChanged,
                &id,
                "translation",
            )
        }
        Message::PlannerStepFinished {
            plan,
            context,
            spec_sha256,
            result,
        } => {
            let plan_id = plan.id.clone();
            let ok = actor
                .finish_planner_step(*plan, &context, &spec_sha256, result)
                .is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::TaskChanged,
                &plan_id,
                "plan",
            )
        }
        Message::NewsFinished { source_id, result } => {
            let ok = actor.finish_news_refresh(&source_id, result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::SourceChanged,
                &source_id,
                "news_refresh",
            )
        }
        Message::NewsTranslationFinished {
            source_id,
            item_id,
            result,
        } => {
            let ok = actor.finish_news_translation(result).is_ok();
            emit_if_ok(
                &mut actor.events,
                ok,
                ServiceEventKind::AnalysisChanged,
                &format!("{source_id}:{item_id}"),
                "news_translate",
            )
        }
        _ => false,
    }
}

struct Arrival {
    message: Option<Message>,
    closed: bool,
}

/// One catalog turn. A completed slot keeps the thread awake until it commits, exhausts,
/// or its deadline passes. Shutdown does not assume another schedule tick will arrive.
fn poll_catalog(
    actor: &mut Actor,
    receiver: &mut mpsc::Receiver<Message>,
    stopping: &watch::Sender<bool>,
    stopped: &mut bool,
    shutdown: &mut bool,
    started: Instant,
) -> bool {
    let runtime = actor.runtime.clone();
    let wait = actor.pool.settlement_wait(actor.settlement_clock.now());
    let arrival = wait_message(&runtime, receiver, wait);
    if let Some(message) = arrival.message {
        dispatch(actor, message, stopping, stopped, shutdown, started);
    } else if arrival.closed {
        if !actor.pool.has_settlement() {
            return false;
        }
        if !actor.pool.settlement_due(actor.settlement_clock.now()) {
            thread::sleep(actor.pool.hold_pause(actor.settlement_clock.now()));
        }
    }
    if actor.pool.has_settlement() {
        let failed = actor.drive_settlement().is_err();
        mark_failed(actor, stopping, stopped, failed);
    }
    if *shutdown && actor.idle() {
        return false;
    }
    if arrival.closed && !actor.pool.has_settlement() {
        return false;
    }
    true
}

fn wait_message(
    runtime: &tokio::runtime::Handle,
    receiver: &mut mpsc::Receiver<Message>,
    wait: Option<Duration>,
) -> Arrival {
    match wait {
        None => match receiver.blocking_recv() {
            Some(message) => Arrival {
                message: Some(message),
                closed: false,
            },
            None => Arrival {
                message: None,
                closed: true,
            },
        },
        Some(duration) if duration.is_zero() => match receiver.try_recv() {
            Ok(message) => Arrival {
                message: Some(message),
                closed: false,
            },
            Err(mpsc::error::TryRecvError::Empty) => Arrival {
                message: None,
                closed: false,
            },
            Err(mpsc::error::TryRecvError::Disconnected) => Arrival {
                message: None,
                closed: true,
            },
        },
        Some(duration) => match runtime.block_on(tokio::time::timeout(duration, receiver.recv())) {
            Ok(Some(message)) => Arrival {
                message: Some(message),
                closed: false,
            },
            Ok(None) => Arrival {
                message: None,
                closed: true,
            },
            Err(_elapsed) => Arrival {
                message: None,
                closed: false,
            },
        },
    }
}

fn reconcile_scheduled_work(actor: &mut Actor, stopped: bool) -> Result<()> {
    if !stopped {
        actor.reconcile_schedules()?;
        actor.reconcile_directory()?;
        actor.reconcile_monitors()?;
        actor.reconcile_tasks()?;
    }
    Ok(())
}

fn mutation_event(
    operation: &Operation,
) -> Option<(super::events::ServiceEventKind, Option<String>)> {
    use super::events::ServiceEventKind;
    match operation {
        Operation::SetBudget { scope, .. } => {
            Some((ServiceEventKind::BudgetChanged, Some(scope.clone())))
        }
        Operation::RegisterSource { revision_id, .. } => {
            Some((ServiceEventKind::SourceChanged, Some(revision_id.clone())))
        }
        Operation::Record {
            command:
                RecordingOperation::Start { id, .. }
                | RecordingOperation::Hls { id, .. }
                | RecordingOperation::Stop { id }
                | RecordingOperation::Pause { id }
                | RecordingOperation::Retain { id, .. }
                | RecordingOperation::Delete { id }
                | RecordingOperation::Hold { id, .. },
        } => Some((ServiceEventKind::CaptureChanged, Some(id.clone()))),
        Operation::Listen {
            command: super::ListenOperation::Start { id, .. } | super::ListenOperation::Stop { id },
        } => Some((ServiceEventKind::ListenChanged, Some(id.clone()))),
        Operation::Monitor {
            command:
                super::MonitorOperation::Create { id, .. }
                | super::MonitorOperation::Revise { id, .. }
                | super::MonitorOperation::Propose { id, .. }
                | super::MonitorOperation::PublishFinding { monitor: id, .. }
                | super::MonitorOperation::PublishBriefing { monitor: id, .. },
        } => Some((ServiceEventKind::MonitorChanged, Some(id.clone()))),
        Operation::Task {
            command:
                super::TaskOperation::Create { id, .. }
                | super::TaskOperation::Checkpoint { id, .. }
                | super::TaskOperation::FreezeEvidence { id, .. }
                | super::TaskOperation::Execute { id, .. }
                | super::TaskOperation::Publish { id, .. }
                | super::TaskOperation::Cancel { id, .. }
                | super::TaskOperation::Collect { id, .. }
                | super::TaskOperation::CancelCollection { id, .. }
                | super::TaskOperation::Process { id, .. }
                | super::TaskOperation::CancelProcessing { id, .. }
                | super::TaskOperation::WithdrawProcessing { id, .. }
                | super::TaskOperation::Plan { id, .. }
                | super::TaskOperation::CancelPlan { id },
        } => Some((ServiceEventKind::TaskChanged, Some(id.clone()))),
        Operation::Task {
            command: super::TaskOperation::AddPlannerProfile { .. },
        } => Some((ServiceEventKind::TaskChanged, None)),
        Operation::Claim {
            command:
                super::ClaimOperation::Create { id, .. }
                | super::ClaimOperation::Revise { id, .. }
                | super::ClaimOperation::Sighting { claim: id, .. }
                | super::ClaimOperation::Passage { claim: id, .. }
                | super::ClaimOperation::Evidence { claim: id, .. }
                | super::ClaimOperation::Status { claim: id, .. },
        } => Some((ServiceEventKind::ClaimChanged, Some(id.clone()))),
        Operation::Analysis {
            command:
                super::AnalysisOperation::Admit { id, .. }
                | super::AnalysisOperation::Publish { id, .. }
                | super::AnalysisOperation::Transcribe { id, .. }
                | super::AnalysisOperation::Correct { id, .. }
                | super::AnalysisOperation::Translate { id, .. }
                | super::AnalysisOperation::Verify { id, .. }
                | super::AnalysisOperation::Cancel { id, .. },
        } => Some((ServiceEventKind::AnalysisChanged, Some(id.clone()))),
        Operation::Schedule {
            command:
                super::ScheduleOperation::Create { id, .. }
                | super::ScheduleOperation::Revise { id, .. },
        } => Some((ServiceEventKind::ScheduleChanged, Some(id.clone()))),
        Operation::SourceMaintenance {
            command:
                super::SourceMaintenanceOperation::ProposeRepair { id, .. }
                | super::SourceMaintenanceOperation::AcceptRepair {
                    child_revision: id, ..
                }
                | super::SourceMaintenanceOperation::RejectRepair { id, .. },
        } => Some((ServiceEventKind::SourceChanged, Some(id.clone()))),
        Operation::Radio {
            command:
                super::DirectoryOperation::SetFavorite { id, .. }
                | super::DirectoryOperation::Add {
                    revision_id: id, ..
                }
                | super::DirectoryOperation::SetPolicy { id, .. }
                | super::DirectoryOperation::ClearPolicy { id },
        } => Some((ServiceEventKind::DirectoryChanged, Some(id.clone()))),
        Operation::News { command } => news_mutation_event(command),
        Operation::Stop {} => Some((ServiceEventKind::ServiceStopping, None)),
        _ => None,
    }
}

fn news_mutation_event(
    command: &super::NewsOperation,
) -> Option<(super::events::ServiceEventKind, Option<String>)> {
    match command {
        super::NewsOperation::AddSource { spec } => Some((
            super::events::ServiceEventKind::SourceChanged,
            Some(spec.id.clone()),
        )),
        super::NewsOperation::Refresh { id, .. } => Some((
            super::events::ServiceEventKind::SourceChanged,
            Some(id.clone()),
        )),
        super::NewsOperation::TranslateItem {
            source_id, item_id, ..
        } => Some((
            super::events::ServiceEventKind::AnalysisChanged,
            Some(format!("{source_id}:{item_id}")),
        )),
        super::NewsOperation::PublishFinding { spec } => Some((
            super::events::ServiceEventKind::MonitorChanged,
            Some(spec.monitor_id.clone()),
        )),
        super::NewsOperation::GeotagItem {
            source_id, item_id, ..
        } => Some((
            super::events::ServiceEventKind::SourceChanged,
            Some(format!("{source_id}:{item_id}")),
        )),
        _ => None,
    }
}

fn answer(
    actor: &mut Actor,
    operation: Operation,
    reply: oneshot::Sender<Response>,
    stopping: &watch::Sender<bool>,
    stopped: &mut bool,
    started: Instant,
) {
    let stop = matches!(operation, Operation::Stop {});
    let is_diag = matches!(operation, Operation::Diagnostics { .. });
    let pending_event = mutation_event(&operation);
    let result = if *stopped {
        Err(Error::ServiceStopped)
    } else {
        actor.apply(operation)
    };
    if let Err(error) = &result
        && !is_diag
    {
        actor
            .diagnostics
            .record(crate::diagnostics::DiagnosticRecord {
                component: crate::diagnostics::DiagnosticComponent::Control,
                stage: "ipc_request",
                outcome: "error",
                error: Some(error),
                entity_id: None,
                duration_ms: None,
                count: None,
            });
    }
    if result.is_ok()
        && let Some((kind, entity)) = pending_event
    {
        actor.events.emit(kind, entity.as_deref(), None);
    }
    if stop && result.is_ok() {
        *stopped = true;
        actor.stop();
        stopping.send_replace(true);
    }
    let latest_cursor = actor.events.latest_cursor();
    let event_epoch = actor.events.instance_epoch();
    let result = result
        .map(|mut snapshot| {
            if snapshot.event_cursor.is_none() {
                snapshot.event_cursor = Some(latest_cursor);
            }
            if snapshot.event_epoch.is_none() {
                snapshot.event_epoch = Some(event_epoch);
            }
            snapshot.service = Some(ServiceView {
                process_id: std::process::id(),
                uptime_seconds: started.elapsed().as_secs(),
                stopping: stop,
                maximum_clients: super::MAX_CLIENTS,
            });
            snapshot
        })
        .map_err(|error| failure(&error));
    let _ = reply.send(Response {
        version: PROTOCOL_VERSION,
        result,
    });
}

async fn segment_reply(
    catalog: &mpsc::Sender<Message>,
    token: CaptureVersion,
    action: SealAction,
) -> Result<SealReply> {
    let (reply, waiter) = oneshot::channel();
    catalog
        .send(Message::Segment {
            token,
            action,
            reply,
        })
        .await
        .map_err(|_| Error::ServiceStopped)?;
    waiter.await.map_err(|_| Error::ServiceStopped)?
}

fn failure(error: &Error) -> Failure {
    Failure {
        code: match error {
            Error::InvalidInput(_) | Error::Money(_) | Error::Pricing(_) => "invalid_request",
            Error::ProviderRefused(_) => "provider_refused",
            Error::DestinationDenied => "destination_denied",
            Error::IdempotencyConflict => "idempotency_conflict",
            Error::NotFound => "not_found",
            Error::SourceCapacity | Error::CaptureCapacity | Error::PodcastCapacity => "capacity",
            Error::StorageQuota => "storage_quota",
            Error::MissingMediaStore { .. } => "missing_media_store",
            Error::MissingMediaObject { .. } => "missing_media_object",
            Error::Budget(_) => "budget_rejected",
            Error::ServiceStopped | Error::ServiceRequired => "stopping",
            Error::DirectoryRefreshRate
            | Error::RequestState
            | Error::StaleCapture
            | Error::NativeContainment(_) => "refused",
            Error::CursorExpired => "cursor_expired",
            Error::CursorOtherEpoch => "cursor_other_epoch",
            _ => "catalog_failure",
        }
        .into(),
        message: error.to_string(),
    }
}

struct SpawnedCapture {
    id: String,
    source: HttpSource,
    limits: AcquisitionLimits,
    decoder: String,
    transport: recordings::CaptureTransport,
    icy: bool,
}

fn schedule_id(command: &super::ScheduleOperation) -> Option<String> {
    match command {
        super::ScheduleOperation::Create { id, .. }
        | super::ScheduleOperation::Revise { id, .. } => Some(id.clone()),
        super::ScheduleOperation::List { .. } | super::ScheduleOperation::Show { .. } => None,
    }
}

struct RecordingLaunch {
    id: String,
    source_revision: String,
    seconds: u64,
    maximum_bytes: u64,
    retention: crate::storage::dvr::Retention,
    transport: recordings::CaptureTransport,
    icy: bool,
}

impl RecordingLaunch {
    fn from_command(command: RecordingOperation) -> Result<Self> {
        Ok(match command {
            RecordingOperation::Start {
                id,
                source_revision,
                seconds,
                maximum_bytes,
                retention,
                icy,
            } => Self {
                id,
                source_revision,
                seconds,
                maximum_bytes,
                retention,
                transport: recordings::CaptureTransport::Direct,
                icy,
            },
            RecordingOperation::Hls {
                id,
                source_revision,
                seconds,
                maximum_bytes,
                retention,
                live,
            } => Self {
                id,
                source_revision,
                seconds,
                maximum_bytes,
                retention,
                transport: if live {
                    recordings::CaptureTransport::LiveHls
                } else {
                    recordings::CaptureTransport::Hls
                },
                icy: false,
            },
            _ => return Err(Error::InvalidInput("recording command is not a start")),
        })
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[test]
    fn read_only_operations_emit_no_mutation_event() {
        for op in [
            Operation::Monitor {
                command: super::super::MonitorOperation::List {},
            },
            Operation::Monitor {
                command: super::super::MonitorOperation::Show {
                    id: "m1".into(),
                    version: None,
                },
            },
            Operation::Claim {
                command: super::super::ClaimOperation::List {},
            },
            Operation::Claim {
                command: super::super::ClaimOperation::Show { id: "c1".into() },
            },
            Operation::Task {
                command: super::super::TaskOperation::List {
                    after: None,
                    limit: 16,
                },
            },
            Operation::Task {
                command: super::super::TaskOperation::Show { id: "t1".into() },
            },
            Operation::Task {
                command: super::super::TaskOperation::ListPlannerProfiles {},
            },
            Operation::Analysis {
                command: super::super::AnalysisOperation::Transcript {
                    id: "a1".into(),
                    revision: None,
                    after: None,
                },
            },
            Operation::Worker {
                command: super::super::WorkerOperation::Status {},
            },
            Operation::Worker {
                command: super::super::WorkerOperation::List {},
            },
            Operation::Worker {
                command: super::super::WorkerOperation::MemoStats {},
            },
        ] {
            assert_eq!(mutation_event(&op), None, "unexpected event for {op:?}");
        }
    }

    #[test]
    fn news_and_anomaly_operations_emit_expected_events() {
        for op in [
            Operation::News {
                command: super::super::NewsOperation::ListSources {},
            },
            Operation::News {
                command: super::super::NewsOperation::ShowSource { id: "n1".into() },
            },
            Operation::News {
                command: super::super::NewsOperation::ListItems {
                    source_id: None,
                    limit: 10,
                },
            },
            Operation::News {
                command: super::super::NewsOperation::ShowItem {
                    source_id: "n1".into(),
                    item_id: "i1".into(),
                    revision: None,
                },
            },
            Operation::News {
                command: super::super::NewsOperation::MatchPassages {
                    term: "test".into(),
                    limit: 10,
                },
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::Status {},
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::Enable {},
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::Disable {},
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::List { limit: 10 },
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::Evaluate {
                    keywords: vec!["k".into()],
                },
            },
            Operation::Anomaly {
                command: super::super::AnomalyOperation::EvaluatePlace {
                    place: "Cairo".into(),
                    keywords: vec!["k".into()],
                    min_count: 2,
                },
            },
            Operation::News {
                command: super::super::NewsOperation::ListGeoInferences {
                    source_id: "n1".into(),
                    item_id: "i1".into(),
                    revision: None,
                },
            },
            Operation::News {
                command: super::super::NewsOperation::Corroborate {
                    term: "reservoir".into(),
                    place_filter: None,
                    country_filter: None,
                    window_hours: 24,
                },
            },
        ] {
            assert_eq!(mutation_event(&op), None, "unexpected event for {op:?}");
        }

        assert_eq!(
            mutation_event(&Operation::Claim {
                command: super::super::ClaimOperation::Create {
                    id: "c1".into(),
                    text: "hello".into(),
                },
            }),
            Some((
                super::super::events::ServiceEventKind::ClaimChanged,
                Some("c1".into())
            ))
        );
    }
}
