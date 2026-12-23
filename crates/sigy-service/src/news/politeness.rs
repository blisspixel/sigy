//! Per-host rate limits, poll-interval floor, `Retry-After`, and exponential backoff with jitter (#13).

use crate::{Error, Result, news::DEFAULT_POLL_FLOOR_MS};

const MAX_BACKOFF_MS: u64 = 1_800_000;
const CIRCUIT_BREAKER_THRESHOLD: u32 = 4;

/// Pure deterministic politeness state for one origin host (tested cleanly with fake clocks).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostPolitenessState {
    pub in_flight: bool,
    pub next_allowed_ms: i64,
    pub backoff_step: u32,
    pub crawl_delay_ms: Option<u64>,
    pub consecutive_failures: u32,
}

impl HostPolitenessState {
    /// Enforce automatic polling floor (`>= 30 min`). Explicit manual `refresh` checks host cooldown separately.
    #[must_use]
    pub fn can_poll_auto(last_poll_ms: Option<i64>, poll_floor_ms: i64, now_ms: i64) -> bool {
        let floor = poll_floor_ms.max(DEFAULT_POLL_FLOOR_MS);
        last_poll_ms.is_none_or(|prev| now_ms.saturating_sub(prev) >= floor)
    }

    /// Admit at most one in-flight request per host once the politeness cooldown has elapsed.
    ///
    /// # Errors
    /// Refuses concurrent requests to the same host or requests before `next_allowed_ms`.
    pub fn begin_request(&mut self, now_ms: i64) -> Result<()> {
        if self.in_flight {
            return Err(Error::InvalidInput("host already has an in-flight request"));
        }
        if now_ms < self.next_allowed_ms {
            return Err(Error::InvalidInput("host politeness cooldown active"));
        }
        self.in_flight = true;
        Ok(())
    }

    /// Record a successful request and schedule the next polite window using `max(min_delay_ms, crawl_delay_ms)`.
    pub fn finish_success(&mut self, min_delay_ms: u64, crawl_delay_ms: Option<u64>, now_ms: i64) {
        self.in_flight = false;
        self.backoff_step = 0;
        self.consecutive_failures = 0;
        if let Some(cd) = crawl_delay_ms {
            self.crawl_delay_ms = Some(cd);
        }
        let wait_ms = min_delay_ms.max(self.crawl_delay_ms.unwrap_or(0));
        let wait_i64 = i64::try_from(wait_ms).unwrap_or(i64::MAX);
        self.next_allowed_ms = now_ms.saturating_add(wait_i64);
    }

    /// Record a `429`/`5xx` throttle with `Retry-After` or deterministic exponential backoff + jitter.
    pub fn finish_throttle_or_error(
        &mut self,
        retry_after_secs: Option<u64>,
        jitter_seed: u64,
        min_delay_ms: u64,
        now_ms: i64,
    ) {
        self.in_flight = false;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let base_wait = if let Some(secs) = retry_after_secs {
            secs.saturating_mul(1_000)
        } else {
            let shift = self.backoff_step.min(10);
            let exp = min_delay_ms.saturating_mul(1_u64 << shift);
            let jitter_cap = (exp / 4).max(1);
            let jitter = splitmix64(jitter_seed) % jitter_cap;
            exp.saturating_add(jitter)
        };
        let bounded = base_wait.min(MAX_BACKOFF_MS).max(min_delay_ms);
        let wait_i64 = i64::try_from(bounded).unwrap_or(i64::MAX);
        self.next_allowed_ms = now_ms.saturating_add(wait_i64);
        self.backoff_step = self.backoff_step.saturating_add(1).min(10);
    }

    /// Whether consecutive errors tripped the per-host circuit breaker.
    #[must_use]
    pub const fn circuit_open(&self) -> bool {
        self.consecutive_failures >= CIRCUIT_BREAKER_THRESHOLD
    }
}

/// Parse numeric delta-seconds `Retry-After` header safely cleanly.
#[must_use]
pub fn parse_retry_after_secs(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok().map(|s| s.min(3_600))
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn politeness_enforces_single_inflight_crawl_delay_retry_after_and_floor() {
        let mut host = HostPolitenessState::default();
        assert!(!HostPolitenessState::can_poll_auto(
            Some(1_000),
            1_800_000,
            1_800_999
        ));
        assert!(HostPolitenessState::can_poll_auto(
            Some(1_000),
            1_800_000,
            1_801_000
        ));

        assert!(host.begin_request(1_000).is_ok());
        assert!(host.begin_request(1_000).is_err());
        host.finish_success(5_000, Some(12_000), 2_000);
        assert_eq!(host.next_allowed_ms, 14_000);
        assert!(host.begin_request(13_999).is_err());
        assert!(host.begin_request(14_000).is_ok());

        host.finish_throttle_or_error(Some(45), 99, 5_000, 15_000);
        assert_eq!(host.next_allowed_ms, 60_000);
        assert!(!host.circuit_open());

        for step in 0..3 {
            let now = host.next_allowed_ms;
            assert!(host.begin_request(now).is_ok());
            host.finish_throttle_or_error(None, step + 1, 5_000, now);
        }
        assert!(host.circuit_open());
    }
}
