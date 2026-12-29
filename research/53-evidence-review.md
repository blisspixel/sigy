# What a saved passage can prove

Reviewed 2026-12-27 against [25467dc](https://github.com/blisspixel/sigy/commit/25467dc168d3d59e3223c4487746772598aaeaf6) and the candidate changes. The [issue table](../docs/development/current.md#open-issues-and-decisions) links the ten open items. The next release decision depends on a listener being able to find the right words and get back to the right audio. Keep paid dispatch off. No change here qualifies a publisher, platform, language or supported release.

## Listening, correction and recovery

A useful first experiment was to keep the source offline after recording. The [native fixture](../crates/sigy/tests/support/recognition_fixtures/place_evidence.rs) uses one local feed, a WAV tone and deliberately supplied words. A place inferred from the headline and a publisher location give different results. A shared term links the headline to the citation. A headline-only term is rejected. Revising the transcript leaves the original and its revision intact. The protected reader decodes 0 to 400,000 microseconds. Repeating its request ID returns a receipt without a second decode.

This exposed a real recovery problem. The restored decoder is correctly unset. The old advice to configure just the path would have supplied the default 50 GB quota to a library deliberately set to 1 GB. The [decoder-only operation](../docs/decisions/0154-citation-replay-and-restore.md) fixes the advice and avoids rewriting limits. The Windows fixture passed through backup verification, new-directory restore, refusal before authorization and a fresh replay after it. Physical audibility and the words people actually hear require [operator evidence](../docs/development/review-journey.md).

## Which language experiments come first

The [Spanish service calibration](experiments/local-asr/spanish-recovery.md) follows a fixed set of licensed clips through recognition, term search, playback and restore. Keep the results separate from the synthetic citation test, which also exercises a linked article and translation.

For [#84](https://github.com/blisspixel/sigy/issues/84), use the same frozen input, hardware budget and time boundaries for each comparison. Count a missing or failed job as a result. Measure cold starts, wall time, peak memory and false matches before considering a new default.

- **Recognition, [#85](https://github.com/blisspixel/sigy/issues/85).** The [Parakeet v3 model card](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) covers 25 European languages, including Spanish and French. Arabic, Mandarin, Hindi and Swahili in Sigy's screening set are outside that list. A routed comparison needs an unknown-language fallback and tests of wrong routing. Do not infer local CPU performance from a published leaderboard.
- **Translation, [#86](https://github.com/blisspixel/sigy/issues/86).** [OpenWHO](https://aclanthology.org/2025.wmt-1.8/) tests document context on specialist health text. For broadcast speech, first hold the cue input fixed and vary only model reloads. Then test added context separately with names, numbers, changed speakers and a disjoint second job. Check that a cancelled job cannot leave a process or prior context behind.
- **Term recall, [#87](https://github.com/blisspixel/sigy/issues/87).** [TurboBias](https://arxiv.org/abs/2508.07014) studies GPU phrase biasing. A second pass here must beat literal retrieval at an acceptable false-alarm rate and cost on the intended CPU. Score each term once per clip. Include absent terms, similar sounding names and dates. Keep the first transcript and its timing available for review.
- **Quote review, [#104](https://github.com/blisspixel/sigy/issues/104).** [HALAS](https://arxiv.org/abs/2606.23048) illustrates acoustic judgments by humans. Reference spelling alone cannot label unsupported speech. Use two independent listeners and freeze labels before revealing risk scores. Compare full, random and targeted playback at matched recall with the [overlap-aware scorer](experiments/language-scorer/quote-review.md). The tenfold time saving remains a target.

## The offline map decision

For [#113](https://github.com/blisspixel/sigy/issues/113), keep the schematic default and offer two opt-in treatments. [Natural Earth land](https://www.naturalearthdata.com/downloads/110m-physical-vectors/110m-land/) is [public domain](https://www.naturalearthdata.com/about/terms-of-use/). At this scale many small islands are absent. Never move a pin to meet a coastline. No online tiles, external images or extra runtime libraries are required. The day boundary uses the existing [solar geometry](../docs/decisions/0038-globe-geometry.md). It says nothing about radio propagation.

The [regenerable mask](../crates/sigy/assets/README.md) adds 100,599 bytes before packaging. It expands on first use to 8 MiB of RGBA pixels. One texture and the latest projected meshes are cached per rendering context. Camera, viewport, treatment, palette, pixel scale or solar position changes invalidate the projected geometry. On the flat map each of two grids has 16,471 vertices and 97,200 indices, or 718,220 bytes of vertex and index data at 20 and 4 bytes apiece. Globe fixtures check a mesh below 1,000,000 bytes. These figures exclude spare vector capacity, staging copies and driver allocations.

On Windows 11 x64, Ryzen 9 5950X, concurrent builds, unoptimized Rust test profile, the [offline test](../crates/sigy-desktop/src/globe/atlas/tests.rs) used the same 32 synthetic pins, camera at 179.9 E on the equator, fixed solar time and 640 by 640 point canvas. It timed UI construction and CPU tessellation. The first sample includes cold work, then 100 frames supply nearest-rank median and p95. Run `cargo test --locked -p sigy-desktop --lib measure_world_desk_layers -- --ignored --nocapture --test-threads=1`.

| Treatment | First, ms | Median, ms | p95, ms |
| --- | ---: | ---: | ---: |
| Schematic | 143.138 | 30.468 | 37.728 |
| Land | 96.104 | 17.913 | 20.856 |
| Shaded land | 101.117 | 17.808 | 21.397 |

The [native capture matrix](../docs/development/interface-images.md#native-desktop-workstation) produced 15 frames on one display. Five presets used 1, 1.5 and 2 pixels per point. The compact high-contrast view wraps recording actions. The fixed-camera fixtures check coast samples, polar clipping (including exact `+-90` pole finite-UV clipping), date-line texture continuity, tiny omitted oceanic islands (Bermuda and Saint Helena pins stay at exact geometric coordinates), far-side selection, dense pin projection and hit testing, WCAG `>= 3.0:1` pin contrast over both day and night land fills across Light, Dark, High-Contrast Light and High-Contrast Dark palettes, consistent smooth twilight shading across land fills and coastlines, subtle sunlit atmospheric limb shading on `Shaded land`, explicit `Fresh`/`Stale`/`Unknown` and independent radio/outlet provenance in the Layers menu, and zero idle rebuilds across repeated frames (`CacheStats` confirms 1 texture upload, 1 mesh build, and 100% cache hits on idle frames).

Release-profile (`cargo test --locked --release -p sigy-desktop --lib measure_world_desk -- --ignored --nocapture --test-threads=1`) offline CPU timings on Windows 11 x64 for the 512-station synthetic catalog fixture (720 by 540 point canvas; cached globe mesh 374,624 bytes, cached flat-map land+water mesh 1,436,440 bytes; first frame cold, 100 subsequent frames nearest-rank median and p95):

| View and scale | Treatment | Cold, ms | Median, ms | p95, ms |
| --- | --- | ---: | ---: | ---: |
| Globe 100% | Schematic | 13.461 | 7.301 | 8.522 |
| Globe 100% | Land | 9.939 | 4.603 | 4.936 |
| Globe 100% | Shaded land | 10.356 | 4.589 | 4.849 |
| Globe 200% | Schematic | 5.564 | 11.874 | 19.202 |
| Globe 200% | Land | 15.561 | 7.192 | 10.281 |
| Globe 200% | Shaded land | 21.286 | 6.573 | 12.451 |
| Flat map 100% | Schematic | 7.663 | 5.986 | 10.381 |
| Flat map 100% | Land | 29.330 | 7.602 | 12.303 |
| Flat map 100% | Shaded land | 17.513 | 6.678 | 9.143 |
| Flat map 200% | Schematic | 8.356 | 5.161 | 6.616 |
| Flat map 200% | Land | 21.416 | 7.041 | 11.175 |
| Flat map 200% | Shaded land | 18.848 | 6.140 | 8.327 |

Before changing the default from `Schematic`, still measure end-to-end GPU presentation latency on real displays, compare timed human identification errors for unfamiliar coasts and small islands (including misses caused by 1:110m generalization), and collect keyboard and physical assistive-technology screen-reader results separately.

## Remaining release decisions

- **Publishers, [#13](https://github.com/blisspixel/sigy/issues/13).** In the [Sitemaps protocol](https://www.sitemaps.org/protocol.html), a sitemap index can date a child sitemap. That is no evidence of an article's publication time or reuse permission. Keep retrieval explicit. For the next permitted publisher record per-URL revisions, redirects, date provenance, per-host spacing, syndication and ambiguous place matches. The loopback example cannot qualify an outlet.
- **Compatibility, [#55](https://github.com/blisspixel/sigy/issues/55).** The [terminal adapter change](https://github.com/ratatui/ratatui/pull/2769) has merged upstream. The released ratatui 0.30.2 and ratatui-termina 0.1.0 combination still needs the existing terminal dependency. Keep Unicode sorting aligned to the frozen Unicode 17 reference. Revisit both on 2027-01-15. A disposable eframe 0.38.1 lock with AccessKit enabled failed `cargo audit --deny warnings` on zbus 5.19.0 ([RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html)) plus the unmaintained [zvariant](https://rustsec.org/advisories/RUSTSEC-2026-0370.html), [zbus_names](https://rustsec.org/advisories/RUSTSEC-2026-0371.html) and [zvariant_derive](https://rustsec.org/advisories/RUSTSEC-2026-0372.html). Keep that trial outside product dependencies. Recheck by 2027-03-15 with actual assistive technology.
- **Distribution, [#61](https://github.com/blisspixel/sigy/issues/61).** Follow [GitHub's secure workflow guidance](https://docs.github.com/en/actions/reference/security/secure-use) by passing tag input through the environment and validating before writing workflow outputs. Development tags remain source-only. [Build attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations) identify provenance. A trusted update still needs independent signing, enrolled trust, rollback protection and demonstrated recovery on clean machines.
- **Remote authentication, [#101](https://github.com/blisspixel/sigy/issues/101).** [RFC 10073](https://www.rfc-editor.org/rfc/rfc10073.html) addresses composite signatures in X.509. The negotiated TLS key agreement alone cannot establish what signed the peer certificate. Keep claims separate until certificate chains, library support and interoperability have been verified for the exact profile. No remote policy changed.
