# Review captions with Universal Translator

Sigy can hand a page of original transcript cues to a subtitle editor or translator. This optional workflow uses WebVTT. Sigy does not install another app, load its models, start a translation or import the result.

## Copy a page

1. Open a transcript in **Reader**. Note the recording ID, transcript ID and revision. Review the source text before sharing it.
2. Choose **Copy original page as WebVTT**. This puts the loaded page on the system clipboard. Clipboard history, other applications or sync services may retain it. Skip this step for material that cannot leave the library.
3. Paste into a UTF-8 text file named `excerpt.vtt` in a private directory. The time axis starts at the original recording origin. The file contains no audio. It can start well after zero.
4. Open the file in a compatible tool. For [Universal Translator](https://github.com/pueo-labs/universal-translator), check the [model setup and CLI guide](https://github.com/pueo-labs/universal-translator/blob/c249ebcc2db3004a981dbc61f3b02f8374be600f/docs/guide.md#cli-usage) and choose a local model. Keep a separate output file and preserve cue boundaries.
5. Compare the result alongside Reader. Use **Play original** to check a crucial name, number or phrase. Keep corrections separate from the original evidence.

Export normalizes whitespace, escapes subtitle markup and rounds starts down and ends up to milliseconds. External tools may renumber, merge or split cues. Use Sigy's original timestamps and revision for citations. A subtitle file cannot establish the provenance of a translation.

## Integration assessment

On 2026-12-26 a Windows check passed a synthetic pair of Swahili and Japanese cues through the Sigy formatter and Universal Translator's [Rust subtitle parser](https://github.com/pueo-labs/universal-translator/blob/c249ebcc2db3004a981dbc61f3b02f8374be600f/crates/ut-audio/src/subtitles.rs). The parser preserved both texts and exported millisecond ranges. It assigned indices 1 and 2 to source ordinals 7 and 8. No translation model or clipboard synchronization was tested.

The two workers both use private pipes. Their messages differ. Sigy's [batch runner](../crates/sigy-service/src/execution/translate_batch.rs) binds a prompt and reply to a cue ordinal. Universal Translator's [worker protocol](https://github.com/pueo-labs/universal-translator/blob/c249ebcc2db3004a981dbc61f3b02f8374be600f/crates/ut-model-ipc/src/protocol.rs) uses tagged operations, structured translation requests and prompt settings. The worker is not a drop-in executable for a Sigy profile.

A future adapter should keep one process per bounded job, reset translation context between unrelated recordings, preserve exact cue identity, capture model and prompt provenance and reject missing or reordered replies. Measure cold and warm runs and compare quality against the existing profile on the same licensed material before enabling it. Keep the original text available throughout review.
