# Sigy

Explore a place through local news, radio and recorded speech. Follow a story back to its source, listen to the original audio and compare it with a transcript or translation.

[Install](docs/install.md#install-from-github) · [Explore a place](docs/explore.md) · [Command reference](docs/usage.md) · [Roadmap](ROADMAP.md)

**Development preview.** Sigy runs locally. The native Rust desktop, terminal and CLI share one background service. See [platform and language limits](docs/development/current.md).

## Desktop

Open `sigy-desktop` and choose **World Desk**. Browse regions, countries and cities worldwide. Search for Nairobi to see articles from your saved outlets, switch to nearby radio or search your transcripts. Add a public RSS or Atom feed to start a news collection. You choose when to contact a source.

![World Desk showing Nairobi, two fictional outlets and saved stories labelled by coverage and place mention](docs/images/desktop-news.png)

Use **Layers** to try the [shaded globe](docs/images/desktop-atlas.png) or [flat map](docs/images/desktop-map.png) offline. In **Watch**, inspect a saved finding and choose **Play original** to hear the cited passage. The same control appears beside a linked article.

[Compare news and speech](docs/explore.md#compare-mentions) · [Saved evidence](docs/explore.md#save-a-pair-for-review) · [Radio map](docs/images/desktop-dark.png) · [Light mode](docs/images/desktop-light.png) · [Radio DVR](docs/images/desktop-dvr.png) · [Reader](docs/images/desktop-reader.png) · [News wall](docs/images/desktop-outlets.png)

## Terminal

Run `sigy init` once to create a library and start the service. Open `sigy tui` to browse sources, record a broadcast and inspect evidence from the keyboard. On the globe, press `N` to toggle news outlets. See [terminal controls](docs/usage.md#list-explorer).

![Terminal explorer with the selected North Coast station, globe and playback status](docs/images/hero-dark.png)

Both previews use [synthetic data](docs/development/interface-images.md). Try the [offline relay simulation](docs/images/desktop-orbit.png) with `sigy-desktop --demo`.

## Install

These commands build both interfaces from `main`. Review the [prerequisites and installer scripts](docs/install.md#prerequisites) first. Omit the desktop setting for a terminal-only install.

Windows PowerShell:

```powershell
$env:SIGY_WITH_DESKTOP = "1"
irm https://raw.githubusercontent.com/blisspixel/sigy/main/scripts/install.ps1 -ErrorAction Stop | iex
```

macOS or Linux:

```sh
SIGY_WITH_DESKTOP=1 sh -c 's=$(curl --proto =https --tlsv1.2 -fsS https://raw.githubusercontent.com/blisspixel/sigy/main/scripts/install.sh) && sh -c "$s"'
```

For audio, [configure FFmpeg](docs/install.md#first-use). Run `sigy doctor` to check local readiness.

**Upgrading an existing library?** [Back it up with the service stopped](docs/usage.md#backup-and-restore). Update the CLI, service and desktop together for IPC v74. Older catalogs upgrade to v68 on open. After a restore, `sigy dvr set-decoder ABSOLUTE_PATH_TO_FFMPEG` reconnects playback without resetting storage limits.

## What's next

The next milestone is to [verify a full journey](docs/development/review-journey.md) from clean installation to hearing the right passage and restoring the library. Then measure recognition, translation and missed monitor terms on held-out speech. See [open issues and release decisions](docs/development/current.md#open-issues-and-decisions).

## Guides

- [Explore places and sources](docs/explore.md) · [Desktop controls](docs/usage.md#native-desktop-sigy-desktop) · [Podcasts](docs/usage.md#podcasts)
- [Record and replay](docs/usage.md#recording-and-retention) · [Compare languages](docs/usage.md#analysis) · [Review captions](docs/caption-review.md) · [Follow a topic](docs/usage.md#monitors)
- [Documentation](docs/README.md) · [Product intent](INTENT.md) · [Verification and known limits](docs/development/progress.md)

Use only sources you are authorized to access and record. Respect [privacy, copyright and local law](docs/usage.md#lawful-use). Check machine output against the original before quoting it.

## License

Copyright 2026 Nick Seal. Sigy is licensed under the [Apache License, Version 2.0](LICENSE), including its warranty disclaimer and limitation of liability. Third-party software and content retain their own licenses and notices. See [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).
