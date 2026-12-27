# Spanish calibration through the service and restore

Run on 2026-12-27 with the CLI and service sources in [82029dd](https://github.com/blisspixel/sigy/commit/82029dd). Windows 11 Pro x64 build 26300, Ryzen 9 5950X, Rust 1.101.0 debug build, FFmpeg N-113513-gaa3cfd4b5a-20240202. Other compilations were running. No dedicated accelerator, live radio, publisher traffic or paid inference. This checks the path from a local recording to finding a phrase and decoding a cue.

## Acquisition manifest

Under the [language plan](../../../docs/development/language-pipeline.md), reserve 2,024,938,636 bytes for the five files below. HTTPS downloads had an individual byte ceiling equal to each expected size. All five matched size and SHA-256. Retention is local and temporary. No redistribution of models, executables, human speech, references, recognized text or catalogs. The [Google FLEURS dataset](https://huggingface.co/datasets/google/fleurs) is licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Input processing below converts the encoding.

| Pinned origin | License | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| [corpus/train.tsv](https://huggingface.co/datasets/google/fleurs/resolve/70bb2e84b976b7e960aa89f1c648e09c59f894dd/data/es_419/train.tsv) | CC BY 4.0 | 1791549 | `7755cc1bad2759d43a4299a24df08a9702986a0ea8e203412a7c7dd9c3955638` |
| [tmp/whisper.zip](https://github.com/ggml-org/whisper.cpp/releases/download/b5130/whisper-bin-x64.zip) | MIT | 8573270 | `f9ec6c52a2e949b62ab51fa21d0d497958f9e41c3010c157c4e42932d5316f3c` |
| [models/vad.bin](https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin) | MIT | 885098 | `29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf` |
| [models/turbo.bin](https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin) | MIT | 574041195 | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` |
| [corpus/train.tar.gz](https://huggingface.co/datasets/google/fleurs/resolve/70bb2e84b976b7e960aa89f1c648e09c59f894dd/data/es_419/audio/train.tar.gz) | CC BY 4.0 | 1439647524 | `f832ccb74a59f53ec3bceb77e26826d0516ba6a2e8cd1e9a7f8876615a056985` |

Use the [frozen selection](../language-corpus/fleurs-screening-manifest.json) with config `es_419`, split `train`, partition `calibration`. Extract just those four filenames. Check the raw text hashes and filename against the selected TSV rows. Use FFmpeg with the file protocol only, 16 kHz mono PCM s16le WAV. In the [b5130 runtime](https://github.com/ggml-org/whisper.cpp/releases/tag/b5130), `whisper-cli.exe` has SHA-256 `19b976e037c02c0de712fa26096842d4ebafca03c976b12e8e6123215e7aab58`. Use the same turbo and Silero 5.1.2 models as the [earlier calibration](calibration-32.md).

## Procedure

1. Before recognition, select two literal positive terms per raw reference and four additional terms absent from all references. Freeze the local UTF-8 JSON list, SHA-256 `e1995a650081ca69beb64075aee5311c31399170ec18392ad4f22c694d07bb71`. Verify the expected positions against all four TSV rows. This gives eight positives and 40 reference negatives across 48 term and clip combinations. Only 16 negatives are designated absent controls. Some terms relate to the same concept. Treat these counts as descriptive.
2. Create a disposable library with a 1 GB quota and the installed decoder. Add a local turbo profile with four threads, 3,072 MiB committed memory limit and a 300 second deadline. Record each WAV from a one-shot server pinned to IPv4 loopback with limits of 30 seconds and 2 MiB. Close the source after the GET. Admit and publish one pin per recording. Run one contained recognition job per pin through the service.
3. Read the first transcript revision. Decode the first cue to the null output using the exact start and end times and a distinct request ID. Run `analysis search --term` once per frozen term against the four recordings. Count at most one hit per recording per term. Check literal cue matches independently. Do not join adjacent cues or apply spelling or number substitutions.
4. Stop the service, back up, verify and restore into a new directory. Check that the executable path was cleared. Authorize only the decoder and compare DVR policies. Compare the full transcript pages and decode the first cues again using fresh IDs. Check decoder completion and the output byte count on both sides.

The inputs are short read speech from the calibration split. This is a retrieval check. It does not measure scheduled monitor delivery, translation, independent acoustic truth, audible playback, quote safety, held-out error rates or general recognition quality. No holdout was used.

## Original observations

| Sentence group | Input seconds | Job wall ms | Cues | Terms found | First replay range in microseconds | PCM bytes per replay |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| 1087 | 13.50 | 82,334 | 2 | 1 of 2 | 1,410,000 to 6,760,000 | 2,054,400 |
| 264 | 12.18 | 96,129 | 2 | 2 of 2 | 1,060,000 to 6,120,000 | 1,943,040 |
| 773 | 11.34 | 155,646 | 2 | 2 of 2 | 1,310,000 to 5,310,000 | 1,536,000 |
| 831 | 12.66 | 42,595 | 0 | 0 of 2 | 0 to 12,660,000, entire file | 4,861,440 |

The four jobs finished with zero spend. Times use the service's start and finish timestamps under load and include profile verification. These timings cannot rank models. All 48 search decisions agreed with a separate case-insensitive, per-cue substring check. Five of eight reference positives were retrieved. All 40 reference negatives stayed absent, including the 16 designated controls. The three clips with text yielded five of six positives. A name was missing from the first clip's search results. This sample is too small to estimate the false alarm rate.

Group 831 returned `no_text`. The initial harness assumed every success had a first cue and stopped. Resume used the **same** persisted jobs after service restart and played the entire fourth recording explicitly. There was no cue to cite. The [earlier Linux calibration](linux-cpu-calibration-32.md) also recorded an abstention on this file. Report the two unretrieved terms separately from the single miss on a transcript.

All transcript pages matched after restore, including the empty one. All four intervals decoded to the same positive byte counts before and after restore with fresh reader IDs. These counts check length only. The restored DVR reported a quota of 1,000,000,000 bytes, 1,590,072 charged, no reservation, a reserve of 268,435,456 bytes and 14 days of retention. Only the decoder path cleared. Setting it restored the complete previous policy.

## Follow-up on the empty result

FFmpeg `astats` measured a peak of -88.65 dBFS and RMS of -101.08 dBFS on the floating-point source for 831. To check whether quantization explained the empty result, apply `volume=80dB:precision=double` to a separate copy **before** conversion to s16le. Keep output off the audio device. Its peak was -8.65 dBFS, RMS -21.08 dBFS. The service transcript identifies this adjusted WAV by SHA-256 `b6650dda58bb0c23f5b666d1d1df904999dc83273929217805bc06acf0441897`.

One additional job in a separate library took 33,390 ms and again returned `no_text`. No terms matched. The empty transcript survived restore. This exploratory check changed only the input level and library, with the same recognition settings. It did not recover a usable cue or establish what is audible. Keep the abstention visible, flag unusually quiet source material before scoring and leave product gain unchanged.
