# Explore a place

[Install the desktop](install.md#install-from-github) and open `sigy-desktop`. On Home, create a library and start the local service if prompted. You can skip the radio directory and go straight to **World Desk**.

## Start with Nairobi

Type **Nairobi** in the place field and select the city marked **KE**. The globe turns to Nairobi. Choose **News** to see saved articles, **Radio** to see nearby stations, or **Search transcripts** to look for the place name in recorded speech.

![Nairobi with two fictional stories and their sources](images/desktop-news.png)

The example uses fictional outlets. A new library starts empty. Place lookup uses bundled geography. Choosing a place does not contact publishers, fetch a station directory, start audio or send your location anywhere.

## Browse the world

Choose **Regions** for a region or subregion such as Africa, Eastern Africa, the Caribbean or Southeast Asia. **Countries** lists the countries and territories in that region. Pick one to see outlets with matching coverage and enable radio search. Then use **Cities** to browse the entire indexed list for that country. The search box also accepts region, country and city names worldwide. Suggestions use the first page for each name search. Use the menus to reach other matches.

If a town is absent, type the local name and choose **Search this text in transcripts**. This searches saved text without guessing coordinates. **Worldwide** clears the geographic and radio filters. **Rotate view** changes the camera alone.

### Change the map

Choose **Globe** or **Map**, then open **Layers**. **Schematic** is the starting view. **Land** fills coastlines, while **Shaded land** varies the tint with approximate daylight and a subtle sunlit limb. Switching layers keeps your station selection and exact marker coordinates. The **Layers** menu shows the bundled basemap source (`Natural Earth 1:110m v5.1.2`, public domain, static offline geography, never live imagery or tracking), the UTC instant used for approximate daylight, mapped record counts, and explicit **Fresh**, **Stale**, or **Unknown** observation status. Radio stations render as dots, source-declared news outlets as filled squares, and text-inferred coverage as outlined squares; hover any marker to inspect its origin and freshness. The [globe](images/desktop-atlas.png) and [flat map](images/desktop-map.png) use bundled geography. Small islands can be missing at this scale, and pins are never shifted to meet generalized coastlines. A station marker is an approximate directory location. Neither daylight nor the marker predicts reception.

## Add a local news source

1. Select a city or country the outlet covers. On **News**, expand **Add RSS or Atom feed**.
2. Enter the outlet name, a unique ID such as `city-bulletin` and a public HTTPS feed URL published by the outlet. Use only feeds you have permission to access. Avoid private links and tokens.
3. Choose **Review feed** and check the origin and coverage. Confirm to save an immutable source locally. To correct it, create a source with a new ID.
4. Choose **Fetch news** for that outlet and confirm. The service checks the saved policy and runs the request asynchronously. Wait for it to finish, then choose **Reload library**. Reload reads local data only.

The desktop adds feed sources with redirects disabled and a 30-minute minimum polling interval. Fetching an existing source follows its configured policy, which may include article pages. See [news commands and extraction limits](usage.md#news-sources) for diagnostics, individual source history, translations and geotagging.

### Read the labels

| Label | What it tells you |
| --- | --- |
| Outlet coverage | The configured area matches the selected city, country or region. Map points use the declared coordinates. Several outlets can share one point. |
| Place name in text | The selected city name appears as a word or phrase in the displayed title or excerpt. This can surface a story from another area. Names can be ambiguous. |
| Saved | Time since the article revision was fetched. Publication and event times may differ. |

The desktop samples up to 32 recently observed items across all outlets before filtering. City matching checks the title preview and the first 400 characters of the summary or body excerpt. Select an outlet to narrow that sample. **All outlets** restores the area view. An empty result can mean the story fell outside the sample.

Press **F10** in [News](images/desktop-outlets.png) to tour mapped outlets and see a saved headline when available. In Radio the tour follows the current station page. Service events describe local activity. A pin does not establish where a reported event happened.

## Compare mentions

Choose **Compare** in World Desk. Enter a name or phrase, pick a window from six hours to seven days and press **Compare mentions**. For example, try `radio festival` in a library containing these fictional sources.

![Two Nairobi articles and one repeated story beside two recorded passages with the search phrase highlighted](images/desktop-compare.png)

- **Check the scope.** A selected city also sets the country filter. News can match declared coverage or an inferred place from `news geotag`. Recordings need a matching directory country. The city name must also appear in station metadata, speech or a stored translation. Try **Worldwide** to include unaffiliated recordings. With only a region selected the search covers the world.
- **Check the wording.** Compare searches locally, including saved translations. A translated excerpt shows its target language and revision. **Open Reader** opens the source transcript revision. **Play original** asks before playing the exact interval and can fail if the recording has expired.
- **Check the source.** Expand **Source details** to copy an article reference. Repeated articles share a group number. Neither separate groups nor multiple recordings establish independent agreement. A comparison is a snapshot. Run it again to include new material.

Each side checks up to 1,000 recent candidates before filtering and returns up to 100 matches. News uses publication time when available and fetch time otherwise. Recordings use the capture start time. The search is case insensitive and literal. Try other spellings if a name is missing.

## Save a pair for review

1. Start with a [saved audio finding](usage.md#cite-an-article-and-a-recording-together). In **Watch**, select its monitor, enter the finding ID and choose **Inspect Finding**. Select **Play original** to check the cited passage first. Confirm the finding, recording and interval or cancel without starting audio.
2. Return to **World Desk** and choose **Compare**. Search for the exact monitor term. Expand **Source details** under the article. Check the passage from Watch, enter a new finding ID and choose **Review link**. The linked audio comes from Watch, even if other recordings appear beside the article.
3. Confirm only after checking the monitor, article revision and audio finding. The service checks both passages and the monitor's active sources. The link is permanent. Saving it does not preserve the underlying media beyond its retention policy.
4. Choose **Saved findings** and then **Review finding** to revisit the pair. The list spans all monitors and places and shows up to 50 entries. A newer revision leaves the cited words intact. **Play original** uses the same finding ID as Watch. The service checks current availability after confirmation. If retention removed the passage, its text remains readable.

![A fictional Nairobi article and French recording with its English translation and exact playback range](images/desktop-finding.png)

## Compare what you hear

1. Choose **Radio** and set a distance from Nairobi. The radius applies to cached station coordinates. Use **Fetch stations** to request a directory page if needed. [Play or record a station](usage.md#find-a-station) after configuring FFmpeg.
2. Open [Radio DVR](images/desktop-dvr.png) to audition a short segment. Selecting a time is silent. Check the highlighted interval before confirming playback.
3. For recordings with [transcripts](usage.md#analysis), **Search transcripts** sends the place name to Reader using its current archive filters. Try alternate names and spellings. Choose **Play original** on a retained search result to check the passage. **Open Reader** shows the matching transcript revision.

   ![Reader showing fictional French source cues beside English translations with replay controls](images/desktop-reader.png)

4. Compare the source, wording and date before drawing a conclusion. A shared name, a repeated bulletin or a translation can all look like independent agreement. Keep the [original evidence](usage.md#provenance-report-bundles).

For keyboard workflows, open [the terminal explorer](usage.md#list-explorer). For feeds with audio enclosures, see [podcasts](usage.md#podcasts).

## References and limits

The bundled [country index](../assets/countries/cldr-48.2.0/README.md) includes 257 countries and territories. The [place index](../assets/places/geonames-2026-12-08/README.md) includes 2,639 cities and seats of government across 244 of them. Geographic inclusion says nothing about source availability. The 13 territories without indexed cities remain browsable by country.

[Regional groups](../crates/sigy-desktop/src/signals/regions.rs) derive from Unicode CLDR 48.2.0 [territory containment](https://raw.githubusercontent.com/unicode-org/cldr-json/bb334e8d6250c9363e957e131bf7e6d08ec72f91/cldr-json/cldr-core/supplemental/territoryContainment.json) and the bundled English territory names under the [Unicode license](../assets/countries/cldr-48.2.0/LICENSE). The input SHA-256 was `9f7d2eed5278ebb7c302b7536e391708b237945c314d09a206c632c2fab45ee2`. Each geographic group's nested members were expanded into sorted territory codes. Some groups overlap. View centers are approximate. No geographic data is fetched at runtime.
