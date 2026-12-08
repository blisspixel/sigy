# 32-clip Linux CPU recognition and translation calibration replay

Run: 2026-12-08 on Linux x86_64 (`Linux 7.3.6-15-omarchy`, AMD Ryzen 7 7840U, 8 cores / 16 threads, 60 GiB RAM, FFmpeg n9.1). Scope: full frozen FLEURS calibration partition (32 clips across `ar_eg`, `cmn_hans_cn`, `en_us`, `es_419`, `fr_fr`, `hi_in`, `pt_br`, and `sw_ke`), three generated non-speech controls, and English translation of the 28 non-English calibration items from both reference text and `turbo + VAD` ASR text. Every artifact was scored with the upgraded [`scorer-probe`](../language-scorer/README.md) (locked `18.0.0 via unicode-normalization 0.1.26`, deterministic clip-level 95% bootstrap intervals, exact Wilson 95% intervals, paired `compare` differences, and non-gating supplementary `loose-v1` and `grapheme-cer-v1`).

This is calibration and replay evidence under bounded Linux cgroup v2 execution. It is not broadcast qualification, human review, or a language-support claim. The frozen holdout (test) partition was not downloaded or opened. External spend: USD 0.

## Pinned assets and static import check

All models, corpus archives, and evaluator-only `train.tsv` files matched their pinned publisher SHA-256 digests before decoding or execution. Only the 32 frozen calibration clips were extracted from the 8 train archives and decoded with `ffmpeg -protocol_whitelist file` to 16 kHz mono PCM16 WAV inside gitignored `.agents/language-evaluation/`.

| Object | Identity |
| --- | --- |
| ASR runtime | `whisper.cpp` commit `927cfce34f31707e17f2bff35c349632fb9e2c3a` (`b5130`), Linux x86_64 CPU-only build (`whisper-cli` SHA-256 `c636dd5326948f174e43b66a1523e13019869aebce7b943f7489175e1035a97a`) |
| ASR Model A | `ggml-small.bin`, 487,601,967 B, SHA-256 `1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b` |
| ASR Model B | `ggml-large-v3-turbo-q5_0.bin`, 574,041,195 B, SHA-256 `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` |
| Speech-activity gate | `ggml-silero-v5.1.2.bin`, 885,098 B, SHA-256 `29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf` |
| MT runtime | `llama.cpp` commit `7fe450e19305b828c199d602c23a8337aaa1f03b` (`b11146`), Linux x86_64 CPU-only build (`llama-completion` SHA-256 `ae89e9ade864474e0c649537fdc5848281d6ff74b472208cd9b4bb258e3c3c92`) |
| MT Model | `Hy-MT2-1.8B-Q4_K_M.gguf`, 1,133,080,448 B, SHA-256 `dc5f44fcf1fa496ee7ad725982c0c8c553a4de00259b53af84c4b89fb0c06699`, Apache 2.0 |
| Corpus | `google/fleurs` revision `70bb2e84b976b7e960aa89f1c648e09c59f894dd` (CC-BY-4.0, train split only), frozen manifest SHA-256 `487632ee83967f868afa6313d54f544a32cb07075d3b446701b05af870389fd9` |
| Scorer | `scorer-probe` bundle SHA-256 `74f945d43c0782084ded281cf54c12f1aabfb7df2b9acbdcb7f0935ee301abd4`, normalization `nfc17-fixed-white-space-v1` (`18.0.0 via unicode-normalization 0.1.26`), bootstrap seed `5866311538185487698` (10,000 samples) |

Static dynamic-link and undefined-symbol inspection (`ldd` and `nm -u`):

- `whisper-cli` links only `libgomp.so.1`, `libstdc++.so.6`, `libm.so.6`, `libgcc_s.so.1`, and `libc.so.6`, with zero undefined socket or HTTP symbols (`socket`, `connect`, `getaddrinfo`, `bind`, `listen`, `sendto`, `recvfrom`, `curl`, `ssl`).
- `llama-completion` links the same five base libraries (`LLAMA_CURL=OFF`), but imports `bind`, `connect`, `getaddrinfo`, `listen`, and `socket` from `libc.so.6`. Passing `--offline` is an application flag, not an operating-system network sandbox. Delegated Linux cgroup v2 bounds CPU, memory, and task counts only, not network egress.

## Execution boundary and audio preflight

Each inference ran sequentially as an isolated delegated systemd user unit (`systemd-run --user --wait --collect --pipe`) with `TasksMax=256`, `MemorySwapMax=0`, `CPUQuota=400%`, `MemoryMax=2G` (`small + VAD`) or `3G` (`turbo + VAD` and `Hy-MT2`), cleared environment (`env -i OMP_WAIT_POLICY=PASSIVE`), and production flags matching `crates/sigy-service/src/execution/{asr,translate}.rs`:

- ASR: `-t 4 -p 1 --no-gpu -l auto --vad -vm ggml-silero-v5.1.2.bin -np -oj` (300 s deadline).
- MT: `--offline --jinja -st --no-display-prompt --no-warmup -f <prompt> -n 512 -c 4096 --temp 0 -s 0 -t 4 -dev none -ngl 0` (180 s deadline).

Reference-level audio preflight measured peak and RMS dBFS on all 32 decoded WAV files:

- `es_419/train/18118144988866964999.wav` (12.66 s) measured peak `-90.31 dBFS`, RMS `-100.84 dBFS` (source defect, 40 dB quieter than the quietest active speech clip). Both ASR profiles emitted zero cues via Silero VAD in under 0.52 s and recorded explicit `abstained` (`vad-no-speech`) rather than silently dropping the clip from the 32-clip manifest.
- The quietest real speech clip was `sw_ke/train/4093223410493050081.wav` (18.48 s, peak `-38.27 dBFS`, RMS `-60.24 dBFS`), 46 dB quieter than the loudest clip (`sw_ke/train/17623555475101543415.wav`, peak `0.00 dBFS`, RMS `-14.36 dBFS`).
- Non-speech controls (10 s each: digital silence, pink noise, 440 Hz sine): both `small + VAD` and `turbo + VAD` exited `0` with `0` cues on all 3 controls in `0.37 s` to `0.44 s` (peak cgroup memory `563 MiB` for small, `617 MiB` for turbo).

## ASR calibration-32 replay results (issue #66)

Per-language recognized-only rates (`n = 31` speech clips; `es_419` has `3/4` recognized and `1/4` `abstained: vad-no-speech`), with 95% clip bootstrap intervals, exact Wilson 95% language-identification intervals, supplementary `loose-v1` CER and `grapheme-cer-v1`, mean/max RTF, and peak Linux cgroup v2 `memory.peak`:

| Model | Language | Speech clips | LID (95% Wilson) | Frozen CER (95% CI) | Frozen WER (95% CI) | Loose CER | Grapheme CER | RTF mean / max | Peak mem |
| --- | --- | ---: | --- | --- | --- | ---: | ---: | ---: | ---: |
| turbo + VAD | `ar_eg` | 4/4 | 4/4 [0.510, 1.000] | 6.7% [4.4, 10.1] | 27.5% [23.1, 33.7] | 3.9% | 6.7% | 2.97 / 3.82 | 796 MiB |
| turbo + VAD | `cmn_hans_cn` | 4/4 | 4/4 [0.510, 1.000] | 14.0% [10.4, 15.7] | n/a | 1.3% | 14.0% | 3.14 / 4.33 | 796 MiB |
| turbo + VAD | `en_us` | 4/4 | 4/4 [0.510, 1.000] | 4.4% [3.3, 5.0] | 18.9% [16.3, 24.4] | 1.7% | 4.4% | 3.17 / 4.15 | 795 MiB |
| turbo + VAD | `es_419` | 3/4 | 3/3 [0.439, 1.000] | 3.3% [2.7, 3.7] | 12.8% [8.7, 20.0] | 0.6% | 3.3% | 2.62 / 2.81 | 795 MiB |
| turbo + VAD | `fr_fr` | 4/4 | 4/4 [0.510, 1.000] | 1.5% [0.4, 2.7] | 6.8% [2.5, 12.5] | 0.3% | 1.5% | 2.35 / 2.66 | 795 MiB |
| turbo + VAD | `hi_in` | 4/4 | 3/4 [0.301, 0.954] | 26.1% [7.2, 62.4] | 47.2% [27.7, 87.6] | 23.1% | 33.3% | 3.07 / 3.80 | 796 MiB |
| turbo + VAD | `pt_br` | 4/4 | 4/4 [0.510, 1.000] | 3.1% [1.2, 5.7] | 11.2% [4.9, 22.1] | 0.3% | 3.1% | 2.14 / 2.25 | 796 MiB |
| turbo + VAD | `sw_ke` | 4/4 | 4/4 [0.510, 1.000] | 19.5% [7.0, 36.0] | 61.1% [37.8, 99.0] | 17.9% | 19.5% | 2.30 / 2.59 | 796 MiB |
| small + VAD | `ar_eg` | 4/4 | 4/4 [0.510, 1.000] | 17.1% [11.2, 21.4] | 53.8% [45.2, 60.8] | 14.8% | 17.1% | 0.54 / 0.69 | 753 MiB |
| small + VAD | `cmn_hans_cn` | 4/4 | 4/4 [0.510, 1.000] | 41.9% [23.8, 56.8] | n/a | 30.9% | 41.9% | 0.53 / 0.77 | 753 MiB |
| small + VAD | `en_us` | 4/4 | 4/4 [0.510, 1.000] | 4.7% [2.9, 6.8] | 18.9% [10.7, 31.7] | 2.1% | 4.7% | 0.56 / 0.72 | 752 MiB |
| small + VAD | `es_419` | 3/4 | 3/3 [0.439, 1.000] | 3.3% [2.3, 4.3] | 12.8% [8.7, 20.0] | 0.6% | 3.3% | 0.51 / 0.53 | 753 MiB |
| small + VAD | `fr_fr` | 4/4 | 4/4 [0.510, 1.000] | 3.7% [2.8, 4.7] | 16.1% [11.4, 20.8] | 1.1% | 3.7% | 0.45 / 0.51 | 753 MiB |
| small + VAD | `hi_in` | 4/4 | 4/4 [0.510, 1.000] | 25.1% [19.9, 35.0] | 50.9% [39.5, 68.7] | 22.9% | 30.8% | 0.77 / 0.92 | 753 MiB |
| small + VAD | `pt_br` | 4/4 | 4/4 [0.510, 1.000] | 3.6% [2.5, 5.2] | 14.0% [9.4, 20.9] | 1.3% | 3.6% | 0.43 / 0.47 | 753 MiB |
| small + VAD | `sw_ke` | 4/4 | 4/4 [0.510, 1.000] | 31.6% [16.3, 49.2] | 87.4% [70.8, 112.1] | 28.9% | 31.6% | 0.53 / 0.63 | 754 MiB |

Replay fidelity against the published Windows [calibration-32](calibration-32.md) table:

- `small + VAD` matched the published Windows frozen CER and WER to `0.1` percentage points on 7 of 8 languages (`ar_eg`, `cmn_hans_cn`, `en_us`, `es_419`, `fr_fr`, `hi_in`, `pt_br`), differing only by 1 word on `sw_ke` (87.4% vs 86.3% WER; GCC 16 Linux vs MSVC Windows build of `whisper.cpp b5130`).
- `turbo + VAD` matched the published Windows frozen CER and WER to `0.1` percentage points on 6 of 8 languages (`ar_eg`, `cmn_hans_cn`, `en_us`, `es_419`, `fr_fr`, `pt_br`), reproduced the exact `hi_in` -> `ur` Perso-Arabic script substitution on clip `17512382642704834946`, and differed slightly on `hi_in` (47.2% vs 48.1% WER) and `sw_ke` (61.1% vs 62.1% WER).
- Pooled LID across the 31 speech clips matched exactly: `small + VAD` `31/31` (95% Wilson `[0.890, 1.000]`), `turbo + VAD` `30/31` (95% Wilson `[0.838, 0.994]`), confirming wide overlap on 31 clips.
- Across all 31 speech clips on this idle Linux host, `small + VAD` achieved RTF mean `0.54` (median `0.51`, range `0.38` to `0.92`, faster than real time on every clip), while `turbo + VAD` achieved RTF mean `2.72` (median `2.47`, range `1.83` to `4.33`).
- Supplementary `grapheme-cer-v1` differed from scalar CER on Devanagari `hi_in` (`30.8%` vs `25.1%` for `small`; `33.3%` vs `26.1%` for `turbo`), where combining vowel signs and virama sequences cluster into single grapheme clusters.

### Paired bootstrap comparison (`scorer-probe compare`, `turbo - small`)

Negative values indicate lower error for `turbo + VAD` over shared recognized clips (`seed = 5866311538185487698`, 10,000 samples, artifact SHA-256 `d43fcf92032c3e99314c5432670b02b3592a83c99b20d8fbef80d1cb6b957369`):

| Language | Shared clips | Delta CER (95% CI) | Clip wins (turbo / small / tie) | Delta WER (95% CI) |
| --- | ---: | --- | --- | --- |
| `ar_eg` | 4 | -10.3 pp [-14.9, -6.0] | 4 / 0 / 0 | -26.2 pp [-34.1, -17.9] |
| `cmn_hans_cn` | 4 | -27.9 pp [-41.9, -13.2] | 4 / 0 / 0 | n/a |
| `en_us` | 4 | -0.4 pp [-1.7, +0.5] | 1 / 1 / 2 | +0.0 pp [-7.3, +5.8] |
| `es_419` | 3 | +0.0 pp [-0.6, +0.5] | 1 / 1 / 1 | +0.0 pp [+0.0, +0.0] |
| `fr_fr` | 4 | -2.2 pp [-3.2, -1.1] | 4 / 0 / 0 | -9.3 pp [-10.7, -6.7] |
| `hi_in` | 4 | +0.9 pp [-14.9, +28.1] | 3 / 1 / 0 | -3.8 pp [-14.4, +20.9] |
| `pt_br` | 4 | -0.5 pp [-1.4, +0.8] | 3 / 1 / 0 | -2.8 pp [-7.7, +1.8] |
| `sw_ke` | 4 | -12.1 pp [-18.2, -7.3] | 4 / 0 / 0 | -26.3 pp [-40.0, -14.0] |
| **Total (both recognized)** | **31** | **-4.4 pp [-7.8, -0.7]** | **24 / 4 / 3** | **-9.0 pp [-14.2, -4.0]** |

Pairing isolates real profile gains in Arabic, Mandarin, French, and Swahili (`95%` intervals strictly below zero) while showing that English, Spanish, Portuguese, and Hindi (with the single Urdu-script clip) remain indistinguishable from zero on four clips per language.

## Local CPU translation replay (`Hy-MT2-1.8B-Q4_K_M`, `scorer-probe mt-score`)

28 non-English calibration sentences translated into English from published reference text (`n = 28`, total `70.9 s`, median `2.54 s`, max `3.24 s`, peak cgroup memory `1024.0 MiB`) and from Linux `turbo + VAD` ASR text (`n = 27` plus 1 explicit `abstained: asr-abstained-vad-no-speech`, total `65.1 s`, median `2.40 s`, max `2.96 s`, peak cgroup memory `1024.0 MiB`):

| Language | Reference chrF++ (95% CI) | ASR turbo chrF++ (95% CI) | Notes |
| --- | --- | --- | --- |
| `ar_eg` | 53.2 [46.6, 59.1] | 49.0 [43.4, 55.3] | Clip 1087 still mistranslates "roar" as "excrete urine" on both passes |
| `cmn_hans_cn` | 49.9 [44.5, 55.7] | 44.3 [37.7, 49.7] | |
| `es_419` | 59.5 [54.1, 66.3] | 56.8 [50.5, 64.3] | ASR pass has `n = 3` (`18118144988866964999` abstained) |
| `fr_fr` | 57.7 [50.5, 64.4] | 54.5 [49.5, 59.8] | |
| `hi_in` | 60.1 [51.4, 70.3] | 40.8 [28.4, 50.6] | Clip 773 Perso-Arabic ASR output yields fluent unrelated English |
| `pt_br` | 66.0 [55.1, 77.9] | 55.8 [49.5, 59.0] | |
| Six declared languages (pooled) | 57.71 | 49.91 | Matches Windows 57.4 / 50.2 closely |
| `sw_ke` (undeclared for Hy-MT2) | 38.2 [29.5, 46.1] | 26.9 [22.5, 34.6] | Ref flips negation on clip 264; ASR drops date and invents text |
| **All seven (translated only)** | **54.91 [50.55, 59.14]** | **46.45 [41.67, 50.91]** | Matched reference-to-ASR drop: 8.46 chrF++ |

Critical-error heuristic screen (triage aid, not semantic verdict):

- Reference pass (`n = 28`): `0` number flags, `1` negation flag (`sw_ke` clip `4093223410493050081`: `"We haven't yet agreed"` translated as `"We have discussed"`), `9` entity flags, `10` outputs with any flag.
- ASR pass (`n = 27`): `1` number flag and `1` negation flag (both on `sw_ke` clip `4093223410493050081`, where garbled low-level Swahili ASR caused Hy-MT2 to drop `July 1, 2020` and invent `"I have enough money to start a business..."`), `13` entity flags, `13` outputs with any flag.
- Severe errors such as `"roar"` -> `"excrete urine"` (`ar_eg` 1087) still pass number and negation heuristics, confirming heuristic screens cannot substitute for calibrated evaluation.

## Required unqualified cases and standing limits

- **Canadian French (`fr-CA`), Navajo (`nv`), and Klingon (`tlh`)**: remain required substantive content-processing cases under [docs/design/languages.md](../../../docs/design/languages.md). Generic metropolitan French (`fr_fr`) does not qualify `fr-CA`. No lawful reference corpus or qualified local ASR/MT profile exists for these three cases yet; they remain explicitly unqualified gaps.
- **No holdout opening, no broadcast qualification**: all 32 clips come from FLEURS read-speech `train` split (only 4 parallel sentence groups). Holdout (`test`) remains frozen and unopened.
- **No OS network sandbox**: Linux cgroup v2 bounds CPU, memory, and task counts only; `llama-completion` still statically imports glibc socket functions.
- **Profile role separation**: on this CPU host, `small + VAD` runs faster than real time (mean RTF `0.54`, peak `754 MiB`) and fits live/low-latency local monitoring, while `turbo + VAD` provides measurably lower error on Arabic, Mandarin, French, and Swahili at ~5x higher CPU cost (mean RTF `2.72`, peak `796 MiB`), fitting offline/batch or optional GPU profiles.
