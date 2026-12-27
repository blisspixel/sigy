# 0153. Cite a saved audio finding alongside an article

Accepted 2026-12-26. Implements one part of [local news](https://github.com/blisspixel/sigy/issues/13). See [usage](../usage.md#cite-an-article-and-a-recording-together).

A comparison is a temporary search result. People reviewing a story need to refer back to the exact words they inspected after a publisher revises the article or a transcript is corrected.

## Write contract

IPC v73 extends the existing news finding command with an optional audio finding ID. A desktop user selects an existing finding through Watch, checks the article and confirms the link. The CLI accepts an explicit ID. Neither a search nor a text match can publish a link.

The service resolves the selected monitor, its current version and active sources, the article revision and an audio finding on that monitor. The term must occur literally, ignoring case, in the cited news field and the cited cue or eligible translation. The monitor must list that term and follow the recording source. Translated evidence must respect the monitor's effective target and term language. A recording or article alone cannot supply words missing from the other passage.

Catalog v68 adds one optional row per news finding. Composite foreign keys bind both finding IDs and the version to the same monitor. A single transaction writes the news finding, link and publication log. A failed check rolls back all three. An identical retry reuses the citation, including after a monitor revision. A changed or missing audio ID on retry conflicts. Existing news findings receive no inferred links.

## Review contract

Lists show the linked ID and monitor version without copying every cue into a page. A detail read resolves the stored audio finding and checks the term against its pinned monitor version. It reports newer revisions without moving the citation. Retention still governs audio availability. Replay checks the original interval after confirmation. Matching words establish neither source independence nor a confirmed event.

The [migration tests](../../crates/sigy-service/src/storage/news_links_tests.rs) cover rollback, referential integrity and immutability. The [linked finding tests](../../crates/sigy-service/src/storage/recognition/tests/translation/findings/news.rs) use deterministic transcript and translation fixtures.
