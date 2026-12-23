//! Bounded non-blocking cursor event ring for multi-client IPC v63.
//!
//! Capture and catalog authority never wait on slow subscribers. Each state change appends one
//! small metadata event into a fixed-capacity ring (`EVENT_RING_CAPACITY`) and pulses a
//! non-blocking broadcast wakeup. A client whose `since_cursor` has been evicted (or exceeds the
//! live ring after a service restart) receives `gap = true` so it can reload a clean snapshot.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// Maximum retained events in the in-memory service ring before oldest entries evict.
pub const EVENT_RING_CAPACITY: usize = 512;

/// Maximum events returned in one `Operation::Events` response frame.
pub const MAX_EVENT_BATCH: u16 = 64;

/// Maximum long-poll wait per `Operation::Events` exchange (well inside `REQUEST_TIMEOUT`).
pub const MAX_EVENT_WAIT_MS: u16 = 2_000;

const BROADCAST_CAPACITY: usize = 256;
const MAX_ENTITY_BYTES: usize = 128;
const MAX_DETAIL_BYTES: usize = 128;

/// High-level change categories emitted by the live service actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceEventKind {
    CaptureChanged,
    SegmentSealed,
    ListenChanged,
    RetainedChanged,
    PlaybackChanged,
    AnalysisChanged,
    DirectoryChanged,
    MonitorChanged,
    TaskChanged,
    ClaimChanged,
    ScheduleChanged,
    BudgetChanged,
    SourceChanged,
    ServiceStopping,
}

/// One bounded metadata notification in the live service event ring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceEvent {
    pub cursor: u64,
    pub kind: ServiceEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Bounded response to `Operation::Events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventBatch {
    pub instance_epoch: u64,
    pub events: Vec<ServiceEvent>,
    pub earliest_cursor: u64,
    pub latest_cursor: u64,
    /// True when the caller's cursor was evicted or belongs to an earlier service instance.
    pub gap: bool,
}

/// Service-local bounded ring + non-blocking wakeup publisher.
#[derive(Debug)]
pub(crate) struct EventHub {
    instance_epoch: u64,
    ring: VecDeque<ServiceEvent>,
    latest_cursor: u64,
    capacity: usize,
    notify: broadcast::Sender<u64>,
}

fn generate_instance_epoch() -> u64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        let value = u64::from_le_bytes(bytes);
        if value != 0 {
            return value;
        }
    }
    1
}

impl EventHub {
    pub(crate) fn new() -> (Self, broadcast::Sender<u64>) {
        Self::with_capacity_and_epoch(EVENT_RING_CAPACITY, generate_instance_epoch())
    }

    #[cfg(test)]
    pub(crate) fn with_capacity(capacity: usize) -> (Self, broadcast::Sender<u64>) {
        Self::with_capacity_and_epoch(capacity, generate_instance_epoch())
    }

    pub(crate) fn with_capacity_and_epoch(
        capacity: usize,
        instance_epoch: u64,
    ) -> (Self, broadcast::Sender<u64>) {
        let capacity = capacity.max(1);
        let (notify, _) = broadcast::channel(BROADCAST_CAPACITY);
        let hub = Self {
            instance_epoch: instance_epoch.max(1),
            ring: VecDeque::with_capacity(capacity.min(EVENT_RING_CAPACITY)),
            latest_cursor: 0,
            capacity,
            notify: notify.clone(),
        };
        (hub, notify)
    }

    #[must_use]
    pub(crate) const fn instance_epoch(&self) -> u64 {
        self.instance_epoch
    }

    #[must_use]
    pub(crate) const fn latest_cursor(&self) -> u64 {
        self.latest_cursor
    }

    #[must_use]
    pub(crate) fn earliest_cursor(&self) -> u64 {
        self.ring.front().map_or(0, |event| event.cursor)
    }

    /// Record one bounded state-change event without ever blocking the caller.
    pub(crate) fn emit(
        &mut self,
        kind: ServiceEventKind,
        entity_id: Option<&str>,
        detail: Option<&str>,
    ) -> u64 {
        let cursor = self.latest_cursor.saturating_add(1);
        self.latest_cursor = cursor;
        if self.ring.len() >= self.capacity {
            let _ = self.ring.pop_front();
        }
        self.ring.push_back(ServiceEvent {
            cursor,
            kind,
            entity_id: entity_id.and_then(|value| bounded_field(value, MAX_ENTITY_BYTES)),
            detail: detail.and_then(|value| bounded_field(value, MAX_DETAIL_BYTES)),
        });
        let _ = self.notify.send(cursor);
        cursor
    }

    /// Read up to `max_events` events strictly after `since_cursor`.
    #[must_use]
    pub(crate) fn read_since(
        &self,
        since_cursor: u64,
        expected_epoch: Option<u64>,
        max_events: u16,
    ) -> EventBatch {
        let limit = usize::from(if max_events == 0 {
            MAX_EVENT_BATCH
        } else {
            max_events.min(MAX_EVENT_BATCH)
        });
        let earliest = self.earliest_cursor();
        let latest = self.latest_cursor;

        if expected_epoch.is_some_and(|epoch| epoch != self.instance_epoch) {
            return EventBatch {
                instance_epoch: self.instance_epoch,
                events: Vec::new(),
                earliest_cursor: earliest,
                latest_cursor: latest,
                gap: true,
            };
        }

        if latest == 0 {
            return EventBatch {
                instance_epoch: self.instance_epoch,
                events: Vec::new(),
                earliest_cursor: 0,
                latest_cursor: 0,
                gap: since_cursor > 0,
            };
        }
        if since_cursor > latest {
            // Caller holds a cursor from a previous service instance that restarted.
            return EventBatch {
                instance_epoch: self.instance_epoch,
                events: Vec::new(),
                earliest_cursor: earliest,
                latest_cursor: latest,
                gap: true,
            };
        }
        let gap = since_cursor < earliest.saturating_sub(1);
        if since_cursor == latest {
            return EventBatch {
                instance_epoch: self.instance_epoch,
                events: Vec::new(),
                earliest_cursor: earliest,
                latest_cursor: latest,
                gap: false,
            };
        }
        let events = self
            .ring
            .iter()
            .filter(|event| event.cursor > since_cursor)
            .take(limit)
            .cloned()
            .collect();
        EventBatch {
            instance_epoch: self.instance_epoch,
            events,
            earliest_cursor: earliest,
            latest_cursor: latest,
            gap,
        }
    }
}

fn bounded_field(input: &str, max_bytes: usize) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= max_bytes {
        return Some(trimmed.to_owned());
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    (end > 0).then(|| trimmed[..end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_tracks_cursors_pagination_eviction_gaps_and_restart_cursors() {
        let (mut hub, _notify) = EventHub::with_capacity_and_epoch(4, 77);
        let initial = hub.read_since(0, Some(77), 10);
        assert!(!initial.gap);
        assert_eq!(initial.instance_epoch, 77);
        assert_eq!(initial.events, Vec::new());
        assert_eq!(initial.latest_cursor, 0);

        // Stale cursor from a restarted service on an empty ring triggers gap.
        let stale = hub.read_since(5, Some(77), 10);
        assert!(stale.gap);
        assert_eq!(stale.events, Vec::new());

        for idx in 1..=4_u64 {
            let id = format!("rec-{idx}");
            let cursor = hub.emit(ServiceEventKind::SegmentSealed, Some(&id), Some("sealed"));
            assert_eq!(cursor, idx);
        }
        let page1 = hub.read_since(0, Some(77), 2);
        assert!(!page1.gap);
        assert_eq!(page1.events.len(), 2);
        assert_eq!(page1.events[0].cursor, 1);
        assert_eq!(page1.events[1].cursor, 2);
        assert_eq!(page1.earliest_cursor, 1);
        assert_eq!(page1.latest_cursor, 4);

        let page2 = hub.read_since(2, Some(77), 10);
        assert!(!page2.gap);
        assert_eq!(page2.events.len(), 2);
        assert_eq!(page2.events[0].cursor, 3);
        assert_eq!(page2.events[1].cursor, 4);

        // Push 2 more events: cursors 1 and 2 are evicted; earliest is now 3.
        hub.emit(ServiceEventKind::CaptureChanged, Some("rec-5"), None);
        hub.emit(ServiceEventKind::PlaybackChanged, Some("sess-1"), None);

        // Cursor 2 is right before earliest (3), so zero events were lost: gap == false!
        let exact_boundary = hub.read_since(2, Some(77), 10);
        assert!(!exact_boundary.gap);
        assert_eq!(exact_boundary.earliest_cursor, 3);
        assert_eq!(exact_boundary.latest_cursor, 6);
        assert_eq!(exact_boundary.events.len(), 4);
        assert_eq!(exact_boundary.events[0].cursor, 3);

        // Cursor 1 missed cursor 2, which was evicted -> gap == true!
        let lagged = hub.read_since(1, Some(77), 10);
        assert!(lagged.gap);
        assert_eq!(lagged.earliest_cursor, 3);
        assert_eq!(lagged.latest_cursor, 6);
        assert_eq!(lagged.events[0].cursor, 3);

        // Cursor ahead of latest (service restarted with lower counter) -> gap == true!
        let restarted = hub.read_since(99, Some(77), 10);
        assert!(restarted.gap);
        assert_eq!(restarted.events, Vec::new());
    }

    #[test]
    fn two_instance_restart_reports_gap_even_when_new_counter_exceeds_old_cursor() {
        let (mut hub1, _) = EventHub::with_capacity_and_epoch(16, 101);
        for idx in 1..=3_u64 {
            hub1.emit(
                ServiceEventKind::CaptureChanged,
                Some(&format!("old-{idx}")),
                None,
            );
        }
        let client_batch = hub1.read_since(0, None, 10);
        assert!(!client_batch.gap);
        assert_eq!(client_batch.latest_cursor, 3);
        assert_eq!(client_batch.instance_epoch, 101);

        // Restart: new instance starts at cursor 0 with epoch 202 and emits 5 events (latest = 5 > 3).
        let (mut hub2, _) = EventHub::with_capacity_and_epoch(16, 202);
        for idx in 1..=5_u64 {
            hub2.emit(
                ServiceEventKind::CaptureChanged,
                Some(&format!("new-{idx}")),
                None,
            );
        }
        let after_restart = hub2.read_since(
            client_batch.latest_cursor,
            Some(client_batch.instance_epoch),
            10,
        );
        assert!(after_restart.gap);
        assert_eq!(after_restart.instance_epoch, 202);
        assert_eq!(after_restart.events, Vec::new());

        // After client reloads snapshot and adopts epoch 202, incremental reads work normally.
        let resumed = hub2.read_since(3, Some(after_restart.instance_epoch), 10);
        assert!(!resumed.gap);
        assert_eq!(resumed.events.len(), 2);
        assert_eq!(resumed.events[0].cursor, 4);
    }

    #[test]
    fn slow_subscriber_lag_never_blocks_emit() {
        let (mut hub, notify) = EventHub::with_capacity(8);
        let mut slow_rx = notify.subscribe();
        for idx in 0..1000_u32 {
            let id = format!("id-{idx}");
            hub.emit(ServiceEventKind::AnalysisChanged, Some(&id), None);
        }
        assert_eq!(hub.latest_cursor(), 1000);
        assert_eq!(hub.earliest_cursor(), 993);
        assert!(matches!(
            slow_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
    }
}
