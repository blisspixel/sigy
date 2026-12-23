//! Stateful bounded cursor event stream with gap-safe resync and reconnect handling.

use sigy_service::{
    Error,
    control::{MAX_EVENT_BATCH, MAX_EVENT_WAIT_MS, ServiceEvent, ServiceEventKind},
};

use crate::SigyClient;

/// One bounded notification delivered by [`EventStream::next_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventUpdate {
    /// Ordered events strictly after the previous cursor with zero lost entries.
    Events {
        events: Vec<ServiceEvent>,
        latest_cursor: u64,
    },
    /// The caller's cursor was evicted or belonged to a restarted service instance;
    /// callers must reload a fresh snapshot before continuing incrementally.
    ResyncRequired {
        earliest_cursor: u64,
        latest_cursor: u64,
        trailing_events: Vec<ServiceEvent>,
    },
    /// No new events arrived before the bounded wait window expired.
    Idle { latest_cursor: u64 },
    /// Service reported shutdown (`ServiceStopping` or `ServiceStopped`).
    ServiceStopping,
    /// Local transport is temporarily unavailable (e.g., during service restart).
    Disconnected(String),
}

/// Cursor-tracking client subscription over IPC v64 `Operation::Events`.
#[derive(Debug)]
pub struct EventStream {
    client: SigyClient,
    cursor: u64,
    epoch: Option<u64>,
    batch_size: u16,
}

impl EventStream {
    /// Create a stream starting after `initial_cursor` (usually `snapshot.event_cursor`).
    #[must_use]
    pub const fn new(client: SigyClient, initial_cursor: u64) -> Self {
        Self {
            client,
            cursor: initial_cursor,
            epoch: None,
            batch_size: MAX_EVENT_BATCH,
        }
    }

    /// Pin this stream to an observed service `instance_epoch` from a fresh snapshot.
    #[must_use]
    pub const fn with_epoch(mut self, epoch: Option<u64>) -> Self {
        self.epoch = epoch;
        self
    }

    /// Override the maximum number of events fetched per round-trip (clamped to `1..=64`).
    #[must_use]
    pub fn with_batch_size(mut self, max_events: u16) -> Self {
        self.batch_size = max_events.clamp(1, MAX_EVENT_BATCH);
        self
    }

    /// Current acknowledged event cursor.
    #[must_use]
    pub const fn cursor(&self) -> u64 {
        self.cursor
    }

    /// Current observed service `instance_epoch`, if known.
    #[must_use]
    pub const fn epoch(&self) -> Option<u64> {
        self.epoch
    }

    /// Explicitly reset the cursor after reloading a fresh workspace snapshot.
    pub const fn reset_cursor(&mut self, cursor: u64) {
        self.cursor = cursor;
    }

    /// Explicitly reset both cursor and service `instance_epoch` after resyncing.
    pub const fn reset_cursor_with_epoch(&mut self, cursor: u64, epoch: Option<u64>) {
        self.cursor = cursor;
        self.epoch = epoch;
    }

    /// Fetch the next bounded update, waiting up to `wait_ms` (clamped to `MAX_EVENT_WAIT_MS`).
    pub async fn next_update(&mut self, wait_ms: u16) -> EventUpdate {
        let clamped_wait = wait_ms.min(MAX_EVENT_WAIT_MS);
        match self
            .client
            .poll_events_with_epoch(self.cursor, self.epoch, self.batch_size, clamped_wait)
            .await
        {
            Ok(batch) => {
                self.epoch = Some(batch.instance_epoch);
                let stopping = batch
                    .events
                    .iter()
                    .any(|event| event.kind == ServiceEventKind::ServiceStopping);
                if batch.gap {
                    self.cursor = batch.latest_cursor;
                    return EventUpdate::ResyncRequired {
                        earliest_cursor: batch.earliest_cursor,
                        latest_cursor: batch.latest_cursor,
                        trailing_events: batch.events,
                    };
                }
                if let Some(last) = batch.events.last() {
                    self.cursor = last.cursor;
                    if stopping {
                        return EventUpdate::ServiceStopping;
                    }
                    EventUpdate::Events {
                        events: batch.events,
                        latest_cursor: batch.latest_cursor,
                    }
                } else {
                    EventUpdate::Idle {
                        latest_cursor: batch.latest_cursor,
                    }
                }
            }
            Err(Error::ServiceStopped) => EventUpdate::ServiceStopping,
            Err(Error::Remote { code, .. }) if code == "stopping" => EventUpdate::ServiceStopping,
            Err(error) => EventUpdate::Disconnected(error.to_string()),
        }
    }
}
