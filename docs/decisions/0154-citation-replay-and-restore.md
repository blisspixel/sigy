# 0154. Replay a saved citation after recovery

Accepted 2026-12-27. Applies to the local controller, CLI and native desktop.

## Problem

A [linked finding](0153-linked-findings.md) already retains the original citation through corrections. Starting desktop playback from a copied time interval lost the connection to the monitor finding. A [restore](0045-library-backup-and-restore.md) correctly clears the executable path. The previous setup advice used the full DVR configuration command. Supplying just a path to that command also supplies its default limits, which could change a restored library's quota or retention policy.

## Decision

Watch and World Desk use the same confirmation and the existing `listen finding` path. Freeze the monitor ID and finding ID when the user asks to listen. Show the cited recording and time range before dispatch. Changing the current selection must leave this request unchanged. A cancellation launches nothing. A confirmed listen gets a fresh protected-reader request ID and the same stop path as other desktop playback. A deliberate repeat of a CLI request ID inspects the original receipt.

Availability at citation time is historical. The service must still resolve the saved identity and authorize a single retained interval now. A missing recording, gap or absent decoder fails the request. Do not fetch the source or substitute a newer transcript. FFmpeg still receives only locally authorized media.

IPC v74 adds `DvrOperation::SetDecoder`. The CLI accepts `sigy dvr set-decoder ABSOLUTE_PATH_TO_FFMPEG`. Validate an absolute local file as for full configuration. Update only the decoder column in a write transaction. Never copy storage limits through CLI units or read and rewrite a possibly stale policy. Restore uses the same single-column write to clear the decoder. The owner remains responsible for selecting a trusted executable. The check does not establish binary provenance. Catalog v68 and the backup format are unchanged.

## Verification boundary

A decoder can finish an excerpt before the [protected reader](0083-protected-retained-readers.md) sends the rest of the file. A failed write to its local output pipe has the same `retained-pipe-failed` classification as a closed delivery queue. The transport receipt remains failed. The command requires a separate completed decoder report, successful output and proven closure. A file I/O error, checksum mismatch or unknown reader failure still fails the command. The service joins the file owner before issuing a receipt. The reader's error takes precedence over a simultaneous delivery error.

The [operator checklist](../development/review-journey.md) separates the loopback test, which uses an actual decoder and synthetic words, from hearing the right passage on a device. Storage tests also cover invalid paths and policy values that cannot round-trip through whole gigabytes or MiB. Keep a stopped backup before upgrading. Restart the service with matching clients.
