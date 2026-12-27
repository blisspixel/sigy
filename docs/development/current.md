# First release handoff

Reviewed 2026-12-27. **Stage 7 is the goal. No stage has exited.** The verified baseline for the audio and place work is [6a8a028](https://github.com/blisspixel/sigy/commit/6a8a02842a97a76d9771f7118c32be964eeeefef). The [source checkpoint](https://github.com/blisspixel/sigy/releases/tag/v0.1.0-dev.20261226.4) contains no supported binaries or models. See the [roadmap](../../ROADMAP.md#whats-next) and [dated evidence](progress.md).

## What works today

- [World Desk](../explore.md) searches the bundled place index and your own library. A place connects saved news, nearby radio and transcript search. The desktop previews up to 32 recent articles across all configured outlets. [Compare](../explore.md#compare-mentions) searches a larger time window across saved articles, transcript cues and their translations. [Saved findings](../explore.md#save-a-pair-for-review) can link an article to a stored monitor cue. A text mention, an outlet's coverage and an event location are different kinds of information.
- [Reader](../images/desktop-reader.png) pairs source cues with translations. [Radio DVR](../images/desktop-dvr.png) shows gaps and retained intervals. Confirmed replay requires a single available segment. [Caption review](../caption-review.md) describes the optional WebVTT handoff and its limits.
- [World display](../usage.md#world-display) tours mapped sources. The [outlet view](../images/desktop-outlets.png) shows a saved headline, while the [simulation](../images/desktop-display.png) shows fictional routes. Neither measures reception or establishes that two reports describe the same event.
- The [terminal explorer](../usage.md#list-explorer), desktop and CLI share a local service. [Install from source](../install.md). A successful build is one part of platform qualification.

## What passed

[PR 110](https://github.com/blisspixel/sigy/pull/110), [main](https://github.com/blisspixel/sigy/actions/runs/52048966290) and [tag verification](https://github.com/blisspixel/sigy/actions/runs/52054462277) passed at the baseline above. Local Windows verification passed 1,752 tests, 25 native media checks and the visual gallery. All seven crates exceeded 80% line coverage. The desktop measured 81.90%. The [capture notes](interface-images.md) distinguish fixture screenshots from device tests. Keep these figures attached to that revision.

## What evidence to collect next

**First, run one complete journey on a declared device.** Use a fresh library, a permitted feed, a permitted recording and a licensed speech sample. Record the revision, OS, device, model, decoder, language pair, source permissions and expected transcript before starting. Use the [operator checklist](review-journey.md). This tests the handoffs a user depends on and exposes failures that isolated fixtures cannot detect.

**Then measure language quality.** Score held-out recordings by language and device. Keep recognition, translation and named-term recall separate. Compare one candidate at a time against the same baseline. Only evaluate replay prioritization after independent listeners have labelled the material. A correct time range says nothing about the accuracy of the words.

**Before distribution, repeat the journey on every claimed profile.** Include clean installation, migration, restore, resource ceilings, worker isolation, decoder faults and keyboard and screen reader access. Keep a failing or untested profile outside the support list. Require the [stage exits](../../ROADMAP.md#release-stages) and independent signing evidence before changing the updater.

## Open issues and decisions

All nine items below were open at review. The [live tracker](https://github.com/blisspixel/sigy/issues) takes precedence over this snapshot.

| Issue | Next decision and why |
| --- | --- |
| [#55 Dependencies](https://github.com/blisspixel/sigy/issues/55) | Recheck upstream terminal compatibility, Unicode reference stability and accessibility dependencies. A clean advisory scan cannot settle compatibility or accessibility. |
| [#85 Recognition](https://github.com/blisspixel/sigy/issues/85) | Compare the proposed recognizer on supported language routes. Preserve fallback for unknown languages. Record errors, time and peak memory on the same clips. |
| [#86 Translation](https://github.com/blisspixel/sigy/issues/86) | Measure cold and warm per-job translation against the existing path. Check context separation and terminology before choosing a model. Caption interchange alone provides no quality result. |
| [#87 Monitor recall](https://github.com/blisspixel/sigy/issues/87) | Measure missed names and false alarms on held-out positives and negatives before adding a candidate pass. Use the [negative controls](../../research/term-recall/README.md) to isolate false insertions. |
| [#104 Quote review](https://github.com/blisspixel/sigy/issues/104) | Run the [two-listener comparison](language-pipeline.md#proposed-quote-review-experiment). The target is tenfold less listening at matched recall against full review, with a gain over random review. Use the [offline scorer](../../research/experiments/language-scorer/quote-review.md) after collecting labels. |
| [#84 Research priorities](https://github.com/blisspixel/sigy/issues/84) | Record a decision for each child experiment from comparable evidence. Reject changes whose extra cost does not improve the user outcome. |
| [#61 Verified updates](https://github.com/blisspixel/sigy/issues/61) | Qualify signed artifacts, trust enrollment, rollback and clean updates on supported platforms. Keep source updates until these checks pass. |
| [#101 Remote authentication](https://github.com/blisspixel/sigy/issues/101) | Qualify certificate authentication independently of hybrid key agreement before broadening the remote security claim. |
| [#13 Local news](https://github.com/blisspixel/sigy/issues/13) | Check regional feeds, per-URL history, ambiguous place names, repeated syndication and per-host pacing. [Linked citations](../decisions/0153-linked-findings.md) now preserve both revisions. Verify them with permitted publishers and real recordings. This later-stage work does not block the first release. |

Update this page when the candidate changes. Keep historical failures and exact test receipts in [progress](progress.md).
