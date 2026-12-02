# Discovery guidance and searchable actions

Date: 2026-12-02. Status: implemented; current verification belongs in [active work](../development/progress.md). Catalog schema stays v54 and local IPC stays v58.

## Discovery guidance

A failed Radio Browser SRV lookup records `directory mirror discovery: DNS lookup failed`. It does not assert that the machine is offline: network access, DNS configuration, and the directory's DNS service can each cause this failure. Known DNS and connection failures tell the CLI user to check network access and DNS before retrying. The separately labeled retry preserves the library and request filters. Older records containing `directory mirror discovery` receive the same guidance. Parse and policy failures retain their ordinary retry guidance. No resolver detail, URL credentials, or raw transport error is stored.

Home and Find stations show passive first-use guidance when the observed cache is empty. Country selection stays offline. Fetch still requires `R` then `y`. Random exploration is unavailable until stations are cached. Esc dismisses the guidance for this client; observing a populated cache also retires it. A filtered empty page does not imply an empty catalog. A missing directory snapshot stays unknown.

Noninteractive `tui` guidance uses a cache-only JSON search with the startup filters and explicit library. It names `--fetch` as the explicit network step and points scripts and agents to CLI JSON or MCP. MCP still requires an explicit library. This changes no MCP authority.

## Searchable actions

`:` searches actions across Home and every workspace, including explicit Go to entries. `?` searches the current screen's actions. Both derive rows from the existing action table, use case-insensitive substring matching, and bound the query to 128 characters. Control characters in pasted input are discarded. Typing filters and never dispatches shortcuts. Up and Down select, Enter replays the existing direct key, and Esc closes. Existing confirmations remain required.

Actions for another workspace explain that it must be opened first. Selection-menu refusal reasons are reused for the current workspace. CLI equivalents pass through the shared guidance helper and preserve the explicit library. At 80 by 24 or larger the workspace remains visible around the popup. Smaller terminals use the full-screen action list. Linear and monochrome modes retain textual selection and navigation. This is synthetic render evidence, not native key-to-frame or acoustic qualification.

## Verification contract

Regression fixtures cover old and new connectivity records, non-connectivity failures, scoped retries, noninteractive guidance without opening a library, passive and dismissible first use, modal filtering, bounded hostile paste, direct-key equivalence, confirmation, workspace navigation, refusal, and rendered popup/fallback routes. The offline gallery includes the empty Home, action palette, and filtered keys. Full workspace, media, coverage, and hosted gates are recorded separately after execution. Issues 43, 44, and 54 require those receipts before closure. Issue 38's remaining children are 43 and 44.
