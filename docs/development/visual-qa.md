# Production terminal visual QA

The reusable offline gallery runs the actual explorer renderer through Ratatui's
TestBackend. It does not open a library, contact a station or service, start audio,
or use a device. Every observation is a synthetic fixture, including recording
timelines and linked registrations. These pictures establish presentation
evidence, not source availability, native terminal fidelity or audio support.

From the repository root:

```text
cargo visual-qa
```

The command selects one explicitly ignored renderer test. It creates a unique
directory under `target/visual-qa/` and prints the path to `index.html`. Existing
artifacts are preserved. Open that index locally to review the grouped SVG
screenshots. `manifest.json` records each case, dimensions, plain-mode flags and
hashes of the compiled renderer, state, popup, menu, listen, actions, action search, first-use state, globe, spin, monitor, jobs, context and gallery sources;
each adjacent JSON file preserves every terminal cell's symbol, foreground,
background, modifiers, display width and wide-character continuation flag.

The bounded matrix contains 133 frames. The shared sizes are 20 by 8, 80 by 24 and 132 by 40 cells. A layout case also renders 60 by 20 and 90 by 30, Globe also renders 100 by 32 and 120 by 36, context also renders 120 by 36, System includes a containment-blocked case at 80 by 24, and the offline Place picker and Recordings range editor each render at 80 by 24 and 132 by 40 across color, monochrome, linear, and high-contrast modes. One globe frame is a deterministic mid-turn at 80 by 24.
Empty Home, the filtered all-actions palette, and the filtered current-screen keys each use all three shared sizes. The popup keeps its underlying screen at 80 by 24 and 132 by 40; 20 by 8 is the full-screen fallback.
The matrix covers Home and an offline Home; Explore, Live, Recordings, Watch topics, Findings, System, Globe, and Jobs; Listen playing, idle with favorites, and empty at 80 by 24; the recordings list, timeline, menu, and plain linear and monochrome timelines at 80 by 24; the Watch topics list, Coverage, and Passages at 80 by 24; the Findings summary at 80 by 24; Jobs populated, empty, and disconnected at 80 by 24; the action menu and the play dialog at 80 by 24; the key overlay at 80 by 24; filter
and country editors; frozen station context; linked pending, loaded and failed
reads; empty and unobserved cache; disconnected state; pending search; changed
catalog; monochrome, linear, linear-with-color, and high-contrast presentation; and random selected, empty and monochrome results. Random views use immediate reduced-motion jumps and label approximate directory coordinates and eligible cache counts. Podcast controls remain
CLI operations. Jobs is a read-only explorer workspace.

Review the actual user journey, not only whether a label exists. Check selected
identity, applied versus draft scope, bounded unknown and partial statements,
navigation hints, reachable content after scrolling, deliberate focus, original
scripts and connection state at each size. Revisit the same cases after repairs.
At the smallest size, inspect pending, loaded and failed linked reads separately;
the catalog-change warning must remain visible alongside the current read phase.
Independent ordinary tests verify intent is drawn before a synchronous read,
outcome redraw, clock freshness without observation rewrites, unknown versus
observed-empty cache and reachable wrapped monitor passages.

Monitor passage rows are bounded previews. A cut is labeled explicitly, and wrapping
and clipping preserve complete graphemes. Opening a passage shows that row's stored
original, up to the display limit, and the exact interval. The list row uses a clock
label and does not show microseconds.

SVG uses an explicit terminal palette, escaped text, wide-cell positions,
inverted selection and underline. RGB and indexed colors are supported. Font
fallback and shaping depend on the viewer; inspect the cell JSON when a glyph
looks wrong, and retain a native-terminal check for actual backend qualification.
Blink timing and native font rendering are not simulated. The existing private
cell raster can consume the JSON for separate PNG inspection.

The README first screen has a separate command:

```text
cargo readme-hero
```

It draws one 100 by 32 globe frame and overwrites `docs/images/hero-dark.png` and `docs/images/hero-light.png`. The frame is synthetic: a connected service, a selected station, and a listen in progress. Light and dark are two ANSI palettes of the same cells. The rasterizer is in the test module and uses a public-domain 8 by 8 font plus procedural braille. It does not call the private cell rasterizer. [Image provenance](interface-images.md) records the station, clock, and palette. This command is not part of `cargo verify` and does not qualify native terminal fidelity.

Optional globe motion has a separate bounded offline measurement:

```text
cargo test --locked -p sigy spin_render_measurement -- --ignored --nocapture
```

This writes twenty full color production-render timing samples and a final SVG
at each of 80 by 24 and 200 by 60 cells, under a unique gallery's `spin/` directory.
The clock is advanced explicitly by 100 ms per sample, keeping the image
deterministic. Timing includes TestBackend drawing and diffing and excludes
terminal I/O. The ordinary 94-frame gallery stays static.

Ordinary terminal metadata reads still await each service response synchronously. Painting pending
intent before that read improves feedback but does not make quit, resize or
navigation responsive while a request is blocked. The view clock advances on
coarse idle ticks and fresh reloads; it grants no work and changes no immutable
observation timestamp.

Explicit directory fetch has a separate bounded observer, so rendering, quit and
player controls remain available during that operation. This does not make the
other metadata reads asynchronous. Empty/no-match views show the current filtered
fetch command; when quitting with no matches, the full command is also printed
after terminal restoration so a narrow screen does not prevent copying it.
