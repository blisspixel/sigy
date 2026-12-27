//! Represent playback as disjoint source pieces with a clock in cumulative
//! listening time. An interval is reviewed at the last instant needed to
//! cover it, even when pieces were heard out of timeline order.
use serde::Serialize;

use super::{Label, Rating, Recording, Signal, Span, sha256};
use crate::intervals::{BootstrapInterval, DEFAULT_BOOTSTRAP_SAMPLES, bootstrap_ratio};

#[derive(Debug)]
struct Piece {
    span: Span,
    offset: u64,
    window: usize,
}

impl Piece {
    fn heard(&self, budget: u64) -> Span {
        let length = u32::try_from(budget.saturating_sub(self.offset)).unwrap_or(u32::MAX);
        Span(
            self.span.0,
            self.span.1.min(self.span.0.saturating_add(length)),
        )
    }
}

#[derive(Default)]
struct Timeline(Vec<Piece>);

impl Timeline {
    fn add(&mut self, span: Span, window: usize, elapsed: &mut u64) {
        let mut next = span.0;
        let mut fresh = Vec::new();
        for piece in &self.0 {
            if piece.span.0 >= span.1 {
                break;
            }
            if piece.span.0 > next {
                fresh.push(Span(next, piece.span.0));
            }
            next = next.max(piece.span.1);
        }
        if next < span.1 {
            fresh.push(Span(next, span.1));
        }
        for new in fresh {
            self.0.push(Piece {
                span: new,
                offset: *elapsed,
                window,
            });
            *elapsed += new.len();
        }
        self.0.sort_by_key(|p| p.span.0);
    }

    fn completion(&self, span: Span) -> Option<u64> {
        let mut next = span.0;
        let mut finish = 0;
        for piece in &self.0 {
            if piece.span.0 > next {
                break;
            }
            if piece.span.1 <= next {
                continue;
            }
            next = span.1.min(piece.span.1);
            finish = finish.max(piece.offset + u64::from(next - piece.span.0));
            if next == span.1 {
                return Some(finish);
            }
        }
        None
    }
}

#[derive(Serialize)]
pub(super) struct Metrics {
    pub(super) heard_ms: u64,
    milli_minutes_per_recorded_hour: u64,
    windows_started: usize,
    pub(super) listener_a: Score,
    pub(super) listener_b: Score,
    pub(super) consensus: Score,
    pub(super) disagreement: Coverage,
    pub(super) uncertain: Coverage,
}

#[derive(Serialize)]
pub(super) struct Score {
    pub(super) spans: Coverage,
    pub(super) false_alarm_windows: usize,
    pub(super) all_spans_at_ms: Option<u64>,
}

#[derive(Serialize)]
pub(super) struct Coverage {
    pub(super) total: usize,
    pub(super) reviewed: usize,
    missed: usize,
    pub(super) recall: Option<f64>,
    pub(super) recall_interval: Option<BootstrapInterval>,
}

struct Plan<'a> {
    recordings: &'a [&'a Recording],
    timelines: Vec<Timeline>,
    budget: u64,
    seed: u64,
}

impl Plan<'_> {
    fn score(&self, positive: impl Fn(&Label) -> bool) -> Score {
        let mut pairs = Vec::new();
        let mut complete = Some(0_u64);
        let mut false_alarm_windows = 0;
        for (recording, timeline) in self.recordings.iter().zip(&self.timelines) {
            let targets: Vec<_> = recording
                .labels
                .iter()
                .filter(|l| positive(l))
                .map(|l| l.span)
                .collect();
            let mut covered = 0;
            for span in &targets {
                let finish = timeline.completion(*span);
                complete = complete.zip(finish).map(|(a, b)| a.max(b));
                covered += usize::from(finish.is_some_and(|t| t <= self.budget));
            }
            pairs.push((covered, targets.len()));
            // A replay may have several disjoint new pieces. Never count
            // the same window twice or a fully redundant window at all.
            let mut relevant = std::collections::BTreeMap::new();
            for piece in timeline.0.iter().filter(|p| p.offset < self.budget) {
                let heard = piece.heard(self.budget);
                *relevant.entry(piece.window).or_insert(false) |=
                    targets.iter().any(|t| heard.overlaps(*t));
            }
            false_alarm_windows += relevant.values().filter(|found| !**found).count();
        }
        let reviewed = pairs.iter().map(|p| p.0).sum::<usize>();
        let total = pairs.iter().map(|p| p.1).sum::<usize>();
        let recall = if total == 0 {
            None
        } else {
            u32::try_from(reviewed)
                .ok()
                .zip(u32::try_from(total).ok())
                .map(|(k, n)| f64::from(k) / f64::from(n))
        };
        let recall_interval = if pairs.iter().filter(|p| p.1 > 0).count() >= 2 {
            bootstrap_ratio(&pairs, DEFAULT_BOOTSTRAP_SAMPLES, self.seed)
        } else {
            None
        };
        Score {
            spans: Coverage {
                total,
                reviewed,
                missed: total - reviewed,
                recall,
                recall_interval,
            },
            false_alarm_windows,
            all_spans_at_ms: complete.filter(|_| total > 0),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Order {
    Chronological,
    Ranked,
    Random,
}

pub(super) fn measure(recordings: &[&Recording], budget: u64, seed: u64, order: Order) -> Metrics {
    let mut schedule = Vec::new();
    for (index, r) in recordings.iter().enumerate() {
        if order == Order::Chronological {
            let mut start = 0;
            for gap in r
                .gaps
                .iter()
                .copied()
                .chain([Span(r.duration_ms, r.duration_ms)])
            {
                if start < gap.0 {
                    schedule.push((0, String::new(), index, Span(start, gap.0)));
                }
                start = gap.1;
            }
            continue;
        }
        for q in &r.quotes {
            // Outside-only changes have the same priority as stable words.
            let priority = match q.signal {
                Signal::Incomplete => continue,
                Signal::Changed if order == Order::Ranked => 0,
                Signal::Ambiguous if order == Order::Ranked => 1,
                _ => 2,
            };
            let key = format!("{seed}:{}:{}:{}", r.audio_sha256, q.span.0, q.span.1);
            schedule.push((priority, sha256(key.as_bytes()), index, q.span));
        }
    }
    schedule.sort_unstable();
    let mut timelines = Vec::new();
    timelines.resize_with(recordings.len(), Timeline::default);
    let mut windows_started = 0;
    let mut elapsed = 0;
    for (window, (_, _, index, span)) in schedule.into_iter().enumerate() {
        let before = elapsed;
        timelines[index].add(span, window, &mut elapsed);
        windows_started += usize::from(before < budget && elapsed > before);
    }
    let heard_ms = budget.min(elapsed);
    let duration = recordings
        .iter()
        .map(|r| u64::from(r.duration_ms))
        .sum::<u64>();
    let plan = Plan {
        recordings,
        timelines,
        budget,
        seed,
    };
    Metrics {
        heard_ms,
        milli_minutes_per_recorded_hour: heard_ms * 60_000 / duration,
        windows_started,
        listener_a: plan.score(|l| l.ratings[0] == Rating::Unsupported),
        listener_b: plan.score(|l| l.ratings[1] == Rating::Unsupported),
        consensus: plan.score(|l| l.ratings == [Rating::Unsupported; 2]),
        disagreement: plan.score(|l| l.ratings[0] != l.ratings[1]).spans,
        uncertain: plan.score(|l| l.ratings.contains(&Rating::Uncertain)).spans,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_three_window_order_matches_a_per_millisecond_clock() {
        let spans: Vec<_> = (0..5)
            .flat_map(|a| (a + 1..=5).map(move |b| Span(a, b)))
            .collect();
        for &first in &spans {
            for &second in &spans {
                for &third in &spans {
                    let mut timeline = Timeline::default();
                    let mut elapsed = 0;
                    let mut clock = [None; 5];
                    let mut paid = 0;
                    for (index, span) in [first, second, third].into_iter().enumerate() {
                        timeline.add(span, index, &mut elapsed);
                        for ms in span.0..span.1 {
                            clock[ms as usize].get_or_insert_with(|| {
                                paid += 1;
                                paid
                            });
                        }
                    }
                    assert_eq!(elapsed, paid);
                    for &target in &spans {
                        let complete = (target.0..target.1)
                            .try_fold(0, |last, ms| clock[ms as usize].map(|end| last.max(end)));
                        assert_eq!(timeline.completion(target), complete);
                    }
                }
            }
        }
    }
    #[test]
    fn disjoint_pieces_charge_each_ms_once_and_require_full_coverage() {
        let mut t = Timeline::default();
        let mut spent = 0;
        for (window, span) in [
            Span(30, 40),
            Span(10, 20),
            Span(15, 35),
            Span(12, 37),
            Span(50, 60),
        ]
        .into_iter()
        .enumerate()
        {
            t.add(span, window, &mut spent);
        }
        assert_eq!(spent, 40);
        assert_eq!(t.completion(Span(30, 35)), Some(5));
        assert_eq!(t.completion(Span(10, 20)), Some(20));
        assert_eq!(t.completion(Span(10, 35)), Some(30));
        assert_eq!(t.completion(Span(10, 40)), Some(30));
        assert_eq!(t.completion(Span(9, 10)), None);
        assert_eq!(t.completion(Span(20, 51)), None);
    }
}
