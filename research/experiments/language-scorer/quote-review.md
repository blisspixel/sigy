# How much audio would listeners have to replay?

2026-12-26. Research tooling for [#104](https://github.com/blisspixel/sigy/issues/104).
Only a synthetic accounting check is available. The experiment still needs
authorized speech, paired recognizer runs and independent listener labels.
See the [language pipeline plan](../../../docs/development/language-pipeline.md#proposed-quote-review-experiment)
for the evidence required before drawing conclusions.

## Replay a synthetic study

From this directory in PowerShell with the locked dependencies cached, run

```powershell
$study = 'quote-review.synthetic.json'
$sha = (Get-FileHash $study -Algorithm SHA256).Hash.ToLowerInvariant()
cargo run --offline --locked -- quote-review $study $sha
```

For an actual study, pin the approved digest separately before evaluation.
The [example](quote-review.synthetic.json) uses invented IDs. Among 30 seconds
of synthetic audio, both listeners flag a three-second span. Ranked replay
covers that span by the three-second budget. Listener B also flags a stable
error that the replay misses. Inspect `listener_b` alongside `consensus` to see
why a single favorable number can mislead.

## Freeze the inputs

Keep the recording revision, exact model and decoder settings, paired offsets,
raw outputs and any word alignment in the local evidence archive. Record a
SHA-256 of the frozen profile in `profile_sha256`. The scorer checks the
study digest and structure. It trusts the submitted IDs, labels, pair
classifications and inference timings. It never reads the audio or raw words.

- Use schema 1 JSON up to 2 MiB. Provide two distinct pseudonymous listener
  IDs and a fixed unsigned 64-bit seed. Listener IDs and language tags accept
  1 to 64 ASCII letters, digits or hyphens. Use consistent language casing.
- Split independent recordings before tuning. Use unique lowercase SHA-256
  audio digests across `calibration` and `holdout`. The scorer validates both
  and reports only holdout scores by language and material (`speech` or
  `synthetic`). Limit each study to 128 recordings of up to 24 hours each
  and each recording to 256 entries per array.
- All spans are half-open recording-relative integer milliseconds. List missing
  audio as sorted, disjoint `gaps`. Quiet playable silence remains in the audio.
  Listeners independently mark candidate errors, including errors outside
  proposed replay windows. Freeze a common span list and retain both ratings in
  listener order (`supported`, `unsupported`, `uncertain`). Mark ambiguous
  boundaries uncertain. Never infer agreement from an absent rating.
- For quote `[a,b)`, compare `[a-padding,b+padding)` and the same window
  shifted right by `shift_ms`. Both parameters must be positive, with shift at
  most padding and padding at most 60,000 ms. Record `incomplete` exactly
  when either window crosses a gap or recording edge. Quotes and labels
  themselves must be playable. Otherwise compare words inside the quote only.
  Use `changed`, `ambiguous` if timing prevents isolation, `outside_only` for
  a change confined to the margins or `stable` for agreement. Include measured
  incremental compute time as `extra_inference_ms` for every candidate.

## Interpret the controls

The listening budget is 1 to 1,000 thousandths of available audio, rounded
down to milliseconds. Chronological review plays recordings in audio digest
order and skips gaps. Ranked review prioritizes changed quotes, then ambiguous
ones, then stable and outside-only controls. Random review ignores the signal.
Both skip incomplete pairs and break ties by ascending SHA-256 of the UTF-8
string `seed:audio_sha256:start_ms:end_ms` with decimal integers. Neither
reads the labels when ordering quotes.

Each replay plays only newly exposed portions of the quote, in timeline order.
Overlaps cost once. A final window can be clipped at the budget. A target counts
only when fully covered. A false alarm is a started window whose newly heard
portion overlaps no target. For chronological review each continuous playable
stretch is one window, so compare false alarm counts between quote schedules.
The time rate is in thousandths of a minute per hour of recording duration,
including gaps in the denominator. Inference time is separate.

Listener scores count each listener's unsupported spans. Consensus requires
both. Disagreement and uncertainty are reported separately and can overlap.
Recall is null without targets. With targets in at least two recordings,
95% percentile intervals use 10,000 seeded recording resamples of the fixed
budget outcomes, omitting draws with zero targets. They do not measure
variation from new rankings or random seeds.

`all_spans_at_ms` is the earliest listening time reaching full target recall
over the entire schedule, independent of the budget. It is a retrospective
lower bound because a listener cannot know when to stop. `matched_recall`
distinguishes absent targets and unreachable recall. A tenfold gain requires
a ranked cost at most one tenth of all playable audio and strictly less than
the seeded random cost. This arithmetic comparison cannot qualify a profile.
Synthetic gains, stable wording and a single favorable seed cannot establish
real listening savings or verify any quote.
