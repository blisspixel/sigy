# Check a place, a quote and its recording

Use this checklist to collect evidence for [the release handoff](current.md). It is a proposed manual test. It records no completed run. Use a disposable library, permitted material and a known audio output. Keep private URLs, speech and device identifiers out of public logs.

The automated check `nairobi_dispatch_and_recorded_cue_keep_separate_provenance_after_restart` in `cargo verify-media` uses a fresh library, a loopback feed, WAV audio and a stand-in transcript. It checks inferred versus declared location, rejects a one-sided term, preserves the linked passage through correction and restart, and decodes it to the null sink. It also checks a repeated request, verifies the backup, restores to a new directory, and requires a local decoder before another replay. Live coverage, recognition quality, device playback and GUI accessibility still need the manual checks below.

For [linked evidence](../explore.md#save-a-pair-for-review), record the monitor version and both citation IDs. After a service restart, review the saved pair and check the original cue times against the recording. Correct the transcript in the disposable library. Play the same citation from Watch and from the saved pair. Compare the recording and interval in both confirmations. Check that the saved words stay put and the newer revision is flagged. Try linking a term absent from the audio and verify that no finding appears.

## Record the setup

| Field | Value to record |
| --- | --- |
| Candidate | Commit, installation method, OS version, architecture and display scale |
| Hardware | Device class, memory limit, audio output, input method and assistive technology |
| Material | Rights reference, source type, language pair, expected phrase, expected cue bounds and known gap |
| Processing | Decoder version, model profile and digest, offline or authorized network scope |
| Outcome | Pass, fail, blocked or not run for each step, with time and a redacted evidence reference |

## Run the journey

1. **Install and start.** Follow [first use](../install.md#first-use). Check the installed revision with `sigy update --check`, record `sigy doctor` and open the desktop and TUI on the same library. The service should remain available when either client closes.
2. **Find a place.** Browse a region, a country and a city. Confirm the city and country identity before selecting. Try a territory with no indexed city and a name shared by several places. Check that offline browsing does not fetch or play anything.
3. **Check source attribution.** For the optional [news preview](../explore.md), save a permitted feed, inspect it from the CLI, then request one refresh. Compare an outlet covering the city with a separate article mentioning its name. Record which text or source metadata matched. Do not infer independent corroboration from shared wording.
4. **Capture and recover.** Record a permitted source. Close a client during capture and reopen it. Compare the saved recording ID, segment boundaries and gaps across clients. In a disposable fixture with a known gap, verify that the gap and removed segments cannot start a preview.
5. **Find the quote.** Open a transcript, then search its place name in World Desk. Check that results take focus while the existing transcript stays available. Change the query before the first request returns. The last query must own the results. Inspect both the original and translation, including stale revision labels.
6. **Listen and stop.** Cancel the first confirmation. Verify no audio starts. Confirm a retained hit, compare the heard passage to the reference, and check the end boundary. Test stop and a missing output device. Record audible output separately from decoder progress. A missing device must not alter capture.
7. **Check access.** Repeat the selection, confirmation, cancellation and return journey with keyboard and screen reader. Record the first inaccessible control, its announced name and focus destination. Check System, Light, Dark and high contrast at each claimed scale.
8. **Restore.** Follow [backup and restore](../usage.md#backup-and-restore) using a fresh destination. Compare recording identities, retained media, source revisions, gaps, citations and pending liabilities. Check that the decoder is cleared. Run `sigy --data-dir NEW_LIBRARY_DIRECTORY dvr set-decoder ABSOLUTE_PATH_TO_FFMPEG`, compare the exact quota, retention, reserve and usage again and replay with a fresh request. Preserve the original library until the comparison passes.

## Decide what the evidence supports

Report the first failed handoff and the smallest repeatable case. Separate physical observations, service receipts, synthetic fixture results and judgments about language. Use the [language protocol](language-pipeline.md#proposed-quote-review-experiment) for an independent two-listener trial. One successful walkthrough cannot establish recall, general language quality or platform support.
