# Named-term recall on frozen speech clips

Use [the offline scorer](../experiments/language-scorer/README.md) to check whether a transcript preserves the literal words a monitor would match. The 32 calibration clips provide four clips per language. Even a long list of names from one utterance gives just one audio example. This screen cannot qualify recognition on live broadcasts.

## Freeze the list before reading model output

1. Work from the pinned calibration references only. Keep references, lists, outputs and receipts in the ignored `.agents/language-evaluation/` directory. Do not inspect holdout text to select terms.
2. List names, places and numbers as they appear in the original script. Include plausible absent alternatives as explicit controls. Listen to confirm that controls are absent. A transcript can omit spoken words.
3. Freeze the exact JSON bytes and their SHA-256 before scoring either candidate. Keep the term list and reference digest identical across runs.

This synthetic example shows the complete input shape. Select real terms from the references before scoring.

```json
{
  "schema_version": 1,
  "manifest_sha256": "487632ee83967f868afa6313d54f544a32cb07075d3b446701b05af870389fd9",
  "partition": "calibration",
  "terms": [
    {"id":"city-fr","config":"fr_fr","term":"Paris"},
    {"id":"control-fr","config":"fr_fr","term":"Lyon","negative_control":true}
  ]
}
```

The envelope uses `schema_version` 1, `manifest_sha256` from the [frozen manifest](../experiments/language-corpus/fleurs-screening-manifest.json), and `partition` set to `calibration`. Omit `config` only for terms evaluated in all eight languages. Use one entry per literal per language. Unicode lowercase substring matching preserves spaces and accent composition. A global term and a language-specific spelling differing only by case overlap.

## Read the receipts

Run `term-recall` once for each candidate and `term-compare` on the same clip set. Both commands reject a declared control that matches any in-scope reference, including a match inside a longer word. The default for `negative_control` is false. A term that happens to have no reference hits remains distinct from a predeclared control.

- `negative_control_pairs` counts applicable control and clip combinations. A zero denominator means no control evidence. `negative_control_hits` counts combinations where the recognizer produced a match. These hits also count toward ordinary false positives. Paired reports split the hits into `negative_control_hits_a` and `negative_control_hits_b`.
- Compare paired `evaluated_clips` and `clips_with_reference_hits` with `evaluated_pairs` and `reference_hits`. A clip can contribute several terms. The paired bootstrap samples only clips covered by at least one term. A positive recall delta favors B.
- Each combination contributes at most one hit, even if the term occurs several times. Control hits per pair cannot establish false insertions per audio hour. That needs measured durations and timestamped occurrences. Review false candidates against audio and account for runtime overhead before considering a second recognizer.

The tests use synthetic text. A measured baseline still requires the pinned calibration references and both saved recognition outputs. No model or monitor behavior changes here.
