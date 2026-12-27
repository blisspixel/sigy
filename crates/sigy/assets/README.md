# Bundled assets

## Natural Earth land

The optional desktop layers use [1:110m land](https://www.naturalearthdata.com/downloads/110m-physical-vectors/110m-land/), [public domain](https://www.naturalearthdata.com/about/terms-of-use/), from the same Natural Earth v5.1.2 revision as the coastlines. Download [ne_110m_land.geojson](https://raw.githubusercontent.com/nvkelso/natural-earth-vector/f1890d9f152c896d250a77557a5751a93d494776/geojson/ne_110m_land.geojson) separately for regeneration only. The 138,160 byte input has SHA-256 `9e0729ee253ca7d7a5c4ae9395fb1902264c5377c52e224d13dd85010e2835d9`.

Run `cargo run --locked -p sigy-xtask -- land PATH_TO_SOURCE_GEOJSON` from the workspace. The converter checks the source hash and samples 4 by 4 points per texel, pairing ring crossings to preserve holes. The 2048 by 1024 mask runs west to east from the north edge. Each run stores a little-endian 16-bit length and an 8-bit coverage value. The resulting `ne_110m_land.rle` has 100,599 bytes and SHA-256 `c7b9d96cef142a2b12f8411d633cbe50c76b1c1696c8547f9680cb40cab8ebf4`. A generalized coast can omit small islands. Station coordinates and selection come from the directory independently.

## Natural Earth coastline

`ne_110m_coastline.txt` is derived from `geojson/ne_110m_coastline.geojson` in [natural-earth-vector](https://github.com/nvkelso/natural-earth-vector) at tag v5.1.2 (commit `f1890d9f152c896d250a77557a5751a93d494776`). The source file has SHA-256 `851f581ff5ffb844deed8ae1a9ce22e3c4bb3d74fa342cadb5d8e39b41ae7c3c`. [Natural Earth](https://www.naturalearthdata.com/about/terms-of-use/) data is in the public domain; attribution is appreciated and given here.

`cargo run -p sigy-xtask -- coastline PATH_TO_SOURCE_GEOJSON` regenerates the file. It refuses a source with a different hash, writes one line per coastline with `lon,lat` pairs rounded to hundredths of a degree, and drops repeated points after rounding. The result has 134 lines and SHA-256 `00d0e8ce194671fd5ee58c583619a9294360d15af0c8f2cb5b2684ac4decaf6b`.
