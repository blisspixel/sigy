# Recognition window edge tolerance and pre-roll measurement (issue #67)

Run: 2026-12-08 on Linux x86_64 (`Linux 7.3.6-15-omarchy`, AMD Ryzen 7 7840U, 60 GiB RAM). Scope: empirical measurement of how far before a hard mid-speech window cut `whisper.cpp` (`b5130`, SHA-256 `c636dd5326948f174e43b66a1523e13019869aebce7b943f7489175e1035a97a`) with Silero VAD (`ggml-silero-v5.1.2.bin`, SHA-256 `29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf`) places its last decoded cue end, plus an empirical ablation of optional segment-level pre-roll on rewind.

This record backs `EDGE_US = 750_000` (750 ms) and the rejection of segment-level pre-roll in [Decision 0130](../../../docs/decisions/0130-recognition-edge-tolerance-and-linux-cpu-calibration.md). Holdout (test) audio and references were not opened. External spend: USD 0.

## Method

1. **Corpus selection:** All 31 active-speech clips from the frozen 32-clip FLEURS calibration partition across `ar_eg`, `cmn_hans_cn`, `en_us`, `es_419` (3 clips), `fr_fr`, `hi_in`, `pt_br`, and `sw_ke`. Only the verified near-silent source defect `es_419/train/18118144988866964999.wav` (RMS `-100.84 dBFS`) was excluded.
2. **Deterministic mid-speech cut placement (`seed = sigy-cut-edge-v1`):** For each 16 kHz mono PCM16 clip, 100 ms grid points in `[2000 ms, duration_ms - 1500 ms]` were filtered to require active speech energy on both sides of the cut (`[cut - 200 ms, cut]` and `[cut, cut + 200 ms]` RMS above `max(clip_rms - 6 dB, clip_peak - 24 dB, -70 dBFS)`). A `SplitMix64` stream seeded from `SHA-256("sigy-cut-edge-v1:" + asset_id)` chose 3 spaced cuts per clip (`>= 1500 ms` apart where available):
   - `small + VAD` (`ggml-small.bin`, SHA-256 `1be3a9b2...`): all 3 cuts per clip (`93` mid-speech cuts total; `90` emitted at least one cue, `28` emitted multiple cues; `3` very quiet/short prefixes emitted `0` cues).
   - `turbo + VAD` (`ggml-large-v3-turbo-q5_0.bin`, SHA-256 `39422170...`): first 2 cuts per clip (`62` mid-speech cuts total; `62` emitted at least one cue, `6` emitted multiple cues).
3. **Silence-tail negative controls:** 16 active clips (2 per survey language) were padded with `1200 ms` of digital silence after the end of the clip to model a phrase genuinely finished before a pause, and run through both profiles (`32` negative controls total).
4. **Execution flags:** Every run executed inside an isolated delegated systemd user unit (`TasksMax=256`, `MemorySwapMax=0`, `CPUQuota=400%`, `MemoryMax=2G`/`3G`, `env -i OMP_WAIT_POLICY=PASSIVE`) using exact production `sigy-service` recognition flags (`-t 4 -p 1 --no-gpu -l auto --vad -vm <vad> -np -oj`).
5. **Measured quantity:** For each trial with at least one cue, `distance_ms = cut_ms - last_cue.offsets.to`. Positive values mean Whisper ended its last cue strictly before the audio cut; negative values mean Whisper rounded slightly past the cut (within the existing `OVERRUN_US = 1_000_000` cap).

## Empirical edge-distance distribution

Across `152` active mid-speech cut trials that produced cues (`90` `small + VAD` + `62` `turbo + VAD`) and `32` silence-tail negative controls:

| Metric | `small + VAD` (`n = 90` / 93) | `turbo + VAD` (`n = 62` / 62) | Combined (`n = 152`) |
| --- | ---: | ---: | ---: |
| `min` | -30 ms | -30 ms | -30 ms |
| `p50` | 0 ms | -20 ms | 0 ms |
| `p75` | 40 ms | 0 ms | 20 ms |
| `p90` | 530 ms | 100 ms | 400 ms |
| `p95` | 720 ms | 420 ms | 680 ms |
| `p99` | 6100 ms | 680 ms | 950 ms |
| `max` | 6100 ms | 680 ms | 6100 ms |
| Multi-cue `p95` / `max` | 440 ms / 700 ms (`n = 28`) | 0 ms / 0 ms (`n = 6`) | 440 ms / 700 ms (`n = 34`) |
| Caught at old `<= 20 ms` | 61 / 90 (67.8%) | 55 / 62 (88.7%) | 116 / 152 (76.3%) |
| Caught at `<= 40 ms` | 68 / 90 (75.6%) | 55 / 62 (88.7%) | 123 / 152 (80.9%) |
| Caught at `<= 100 ms` | 74 / 90 (82.2%) | 56 / 62 (90.3%) | 130 / 152 (85.5%) |
| Caught at `<= 400 ms` | 78 / 90 (86.7%) | 58 / 62 (93.5%) | 136 / 152 (89.5%) |
| Caught at `<= 500 ms` | 79 / 90 (87.8%) | 59 / 62 (95.2%) | 138 / 152 (90.8%) |
| Caught at `<= 600 ms` | 82 / 90 (91.1%) | 61 / 62 (98.4%) | 143 / 152 (94.1%) |
| **Caught at `<= 750 ms`** | **86 / 90 (95.6%)** | **62 / 62 (100.0%)** | **148 / 152 (97.4%)** |
| Caught at `<= 1000 ms` | 89 / 90 (98.9%) | 62 / 62 (100.0%) | 151 / 152 (99.3%) |
| Silence-tail min / p50 (`n = 16` each) | 1440 ms / 2010 ms | 1740 ms / 2180 ms | 1440 ms min |
| Silence-tail false rewinds (`<= 750 ms`) | 0 / 16 | 0 / 16 | 0 / 32 |

Key observations:

- **Why `20 ms` failed:** Almost one third (`29/90 = 32.2%`) of `small + VAD` mid-speech cuts and `7/62 = 11.3%` of `turbo + VAD` mid-speech cuts ended strictly more than `20 ms` before the cut edge. Examples include `turbo + VAD` ending `590 ms` early on `fr_fr/757611113219543206.wav` (`cut=7300ms`, `last_end=6710ms`), `580 ms` early on `pt_br/16257070509365437712.wav`, and `680 ms` early on `pt_br/4550860285485481058.wav`.
- **Why `750 ms` (`EDGE_US = 750_000`) is selected:** `750 ms` exceeds the empirical 95th percentile of both profiles (`720 ms` for `small + VAD`, `420 ms` for `turbo + VAD`), captures `100%` of `turbo + VAD` cuts (`62/62`), `95.6%` of `small + VAD` cuts (`86/90`), and `100%` of all multi-cue cuts (`34/34`, max `700 ms`), while triggering `0/32` false rewinds on silence-tail negative controls (smallest silence-tail margin `1440 ms`, nearly 2x larger than `750 ms`).
- **Remaining 4 `small + VAD` outliers above `750 ms`:** Three were single-cue Mandarin/Hindi/Portuguese prefixes ending `800 ms`, `900 ms`, and `950 ms` early (which cannot rewind in any case because a single cue starting at the cursor has no internal boundary), and one (`hi_in/1661258379266277852.wav` at `12900 ms`) suffered a Whisper repetition hallucination ending `6100 ms` early. Raising `EDGE_US` past `1000 ms` would risk rewinding genuine inter-sentence pauses without fixing single-cue windows.

## Segment-level pre-roll ablation

To evaluate the optional pre-roll idea in issue #67 (starting the next window `500 ms` or `1000 ms` before the rewind boundary and dropping cues whose midpoint falls before the boundary), all `27` multi-cue clips from the `small + VAD` calibration-32 run whose second cue started at `boundary_ms >= 1000` were sliced at `[boundary_ms - preroll_ms, end)` for `preroll_ms` in `{0, 500, 1000}`. Kept cues were compared against the full-clip tail (`cues[1:]`) by exact match count and character edit distance:

| Pre-roll | Exact match vs full tail | Tail CER vs full tail | Empty outputs | Length overrun (`> +8` chars) |
| --- | ---: | ---: | ---: | ---: |
| **0 ms (current)** | 6 / 27 | **14.41%** (250 / 1735) | 0 | **0 / 27** |
| 500 ms + midpoint filter | 8 / 27 | 40.81% (708 / 1735) | 1 | 7 / 27 |
| 1000 ms + midpoint filter | 4 / 27 | 22.82% (396 / 1735) | 0 | 12 / 27 |

Why segment-level pre-roll failed: `whisper-cli -oj` emits phrase-level cues, not word-level boundaries. When audio from `500 ms` or `1000 ms` before the boundary is included, Whisper frequently merges the final word(s) of the already-published phrase into the first re-heard cue whose midpoint falls past `boundary_ms`. For example, on `en_us/train/2971144117652385766.wav` (`boundary = 5540 ms`, full-clip tail `"festival of arts and sciences."`), `0 ms` produced `"Festival of Arts and Sciences."`, whereas `500 ms` pre-roll produced `"International Festival of Arts and Sciences."`, duplicating `"International"` from the prior cue (`"...is a large international"`).

Segment-level pre-roll is therefore **not** enabled. Keeping `0 ms` pre-roll preserves strict non-duplication across window boundaries, unchanged `TaskSpec` hashes, and exact prefix `decoded_sha256` and `sample_count`.
