# Decision 0130: Recognition edge tolerance, non-blocking asset re-hashing, and Linux CPU calibration replay

Date: 2026-12-08
Status: Accepted (Wave 6; issues #66 and #67)

## Context

Three Wave 6 items required runtime evidence before changing production behavior:

1. **Chunked recognition edge clipping (issue #67):** `crates/sigy-service/src/recognition/cut.rs` used `EDGE_US = 20_000` (20 ms, one whisper.cpp timestamp step). When a spoken word crosses a 30-second window boundary, Whisper with Silero VAD often ends its final decoded cue hundreds of milliseconds before the cut, causing `cut_window` to treat the clipped phrase as finished and advance past it without rewinding.
2. **Calibration-32 replay with intervals and paired comparisons (issue #66):** Wave 4.5 upgraded `research/experiments/language-scorer` (`scorer-probe`) with locked `18.0.0 via unicode-normalization 0.1.26` identity, deterministic clip-level 95% bootstrap intervals, exact Wilson 95% intervals, paired `compare` differences, and supplementary `loose-v1`/`grapheme-cer-v1` metrics, leaving live calibration-32 replay for Wave 6.
3. **Delegated Linux CPU end-to-end execution (S-04):** Running the real `sigy` service inside delegated systemd cgroup v2 (`sigy-*.service/sigy-control`) with real `whisper-cli` (487 MB `ggml-small.bin`) and `llama-completion` (1.13 GB `Hy-MT2-1.8B-Q4_K_M.gguf`) exposed a blocking I/O defect in `execution::asr::recognize` and `execution::translate::translate_cue`: both called the pre-spawn SHA-256 asset re-hash synchronously on the 2-thread Tokio async runtime, starving the `control::run` IPC actor past the 5-second IPC timeout while large model files were hashed and ignoring cancellation during that re-hash.

## Decision

1. **Raise `EDGE_US` from `20_000` to `750_000` (750 ms) in `crates/sigy-service/src/recognition/cut.rs`.**
   - Backed by 152 active mid-speech cut trials (`90` `small + VAD` with cues across 93 cuts; `62` `turbo + VAD` across 62 cuts; deterministic seed `sigy-cut-edge-v1` over all 31 active FLEURS calibration clips) plus 32 silence-tail negative controls (1.2 s digital silence pad after speech) recorded in [cut-boundary-measurement.md](../../research/experiments/local-asr/cut-boundary-measurement.md).
   - At `20 ms`, only `61/90` (`67.8%`) of `small + VAD` cuts and `55/62` (`88.7%`) of `turbo + VAD` cuts (`116/152 = 76.3%` combined) triggered rewind.
   - At `750 ms`, rewind exceeds the empirical 95th percentile for both profiles (`small + VAD` `p95 = 720 ms`, multi-cue max `700 ms`; `turbo + VAD` `p95 = 420 ms`, max `680 ms`), capturing `86/90` (`95.6%`) of `small + VAD` cuts, `62/62` (`100.0%`) of `turbo + VAD` cuts, `148/152` (`97.4%`) combined, and `34/34` (`100%`) of multi-cue mid-speech cuts, with `0/32` false rewinds on silence-tail controls (`min = 1440 ms` small, `1740 ms` turbo).
2. **Reject segment-level pre-roll on rewind.**
   - Tested on 27 multi-cue FLEURS clips (`small + VAD`) at `0 ms`, `500 ms`, and `1000 ms` pre-roll with midpoint cue filtering (`(start + end) / 2 >= boundary`).
   - Because `whisper-cli -oj` emits phrase-level cues rather than word-level boundaries, `500 ms` and `1000 ms` pre-roll degraded tail CER from `14.41%` (`0 ms`) to `40.81%` (`500 ms`) and `22.82%` (`1000 ms`) and duplicated already-published trailing words from the previous phrase in `7/27` (`500 ms`) and `12/27` (`1000 ms`) cases.
   - Keeping `0 ms` pre-roll preserves strict non-duplication across window boundaries, unchanged canonical `TaskSpec` hashes, and exact owned-prefix `decoded_sha256` and `sample_count`.
3. **Offload pre-spawn asset re-hashing to `blocking(&stop, signal, ...)` in `execution/asr.rs` and `execution/translate.rs`.**
   - Both `recognize()` and `translate_cue()` now run `verify_assets`/`AssetCheck` on Tokio's blocking thread pool with shared cancellation signal handling, matching `attempt()` in both modules.
   - Live delegated Linux end-to-end execution of a 40.68 s multi-window French recording through `sigy service start` -> `record start` -> `analysis transcribe` (`whisper-cli + ggml-small + Silero VAD`) -> `analysis translate` (`llama-completion + Hy-MT2-1.8B`) -> `doctor` -> `service stop` completed cleanly with zero IPC timeouts across continuous 500 ms status polling, 2 non-overlapping coverages, 6 aligned French/English cue pairs, 2 block `fr` language spans, 4 drained `cgroup_v2` `worker_observations` rows, measured recognition pace (`1065 ms` wall per audio second), and `$0.000000` paid spend.
4. **Record Linux CPU calibration-32 ASR/MT replay and paired comparisons in [linux-cpu-calibration-32.md](../../research/experiments/local-asr/linux-cpu-calibration-32.md).**
   - `small + VAD` matched published Windows frozen WER/CER to `0.1` percentage points on 7 of 8 survey languages (1-word difference on `sw_ke`), `turbo + VAD` matched 6 of 8 (reproducing the exact `hi_in` -> `ur` Perso-Arabic script substitution on clip `17512382642704834946`), pooled LID Wilson 95% intervals matched exactly (`small` `31/31 [0.890, 1.000]`, `turbo` `30/31 [0.838, 0.994]`), all 6 non-speech controls emitted `0` cues, and paired `scorer-probe compare` isolated statistically significant `turbo` gains over `small` in Arabic, Mandarin, French, and Swahili (`-4.4 pp [-7.8, -0.7]` pooled CER; `-9.0 pp [-14.2, -4.0]` pooled WER).
   - `Hy-MT2-1.8B-Q4_K_M` scored `54.91 chrF++ [50.55, 59.14]` on reference text (`57.71` six declared languages) and `46.45 [41.67, 50.91]` on `turbo + VAD` ASR text (`49.91` six declared languages), median `2.40` to `2.54 s/sentence`, `1024 MiB` peak cgroup memory.

## Consequences and limits

- No catalog schema or IPC version change is required (stays schema v56, IPC v59).
- All calibration results come from the frozen FLEURS read-speech `train` partition (`4` parallel sentence groups); holdout (`test`) remains frozen and unopened, and broadcast speech remains unqualified.
- Canadian French (`fr-CA`), Navajo (`nv`), and Klingon (`tlh`) remain required unqualified content-processing cases with no qualified local profile or lawful reference corpus yet.
- Linux delegated cgroup v2 bounds CPU, memory, and task count only, not network egress; static inspection confirmed `whisper-cli` has zero network symbols while `llama-completion` still imports glibc socket symbols even when invoked with `--offline`.
- `processkit 3.3.4` currently records `mechanism = "cgroup_v2"` with `NULL` `peak_memory_bytes` and `cpu_time_us` on drained Linux worker groups, so `sigy doctor` honestly keeps job-object cost accounting separate and unmeasured on Linux until Linux cgroup accounting is added to `processkit` and surfaced by mechanism.
