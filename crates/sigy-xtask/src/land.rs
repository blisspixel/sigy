//! Reproducible 4 by 4 coverage samples per texel from pinned Natural Earth polygons.
use std::{fs, path::Path};

const SOURCE: &str = "9e0729ee253ca7d7a5c4ae9395fb1902264c5377c52e224d13dd85010e2835d9";
const WIDTH: u16 = 2048;
const HEIGHT: u16 = WIDTH / 2;
const SAMPLES: u16 = 4;

#[derive(serde::Deserialize)]
struct Document {
    features: Vec<Feature>,
}

#[derive(serde::Deserialize)]
struct Feature {
    geometry: Polygon,
}

#[derive(serde::Deserialize)]
struct Polygon {
    #[serde(rename = "type")]
    kind: String,
    coordinates: Vec<Vec<[f64; 2]>>,
}

pub(super) fn convert(source: &Path, output: &Path) -> Result<(), String> {
    if crate::vendor::hash_file(source)? != SOURCE {
        return Err("unexpected Natural Earth land source digest".into());
    }
    let bytes = fs::read(source).map_err(|e| e.to_string())?;
    let mask = render(serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)?;
    fs::write(output, encode(&mask)).map_err(|e| e.to_string())
}

// The pinned rings split at the date line. Half-open scan edges cross a
// shared vertex once. Pairing all crossings also handles interior water.
fn render(document: Document) -> Result<Vec<u8>, String> {
    let mut edges = Vec::new();
    for feature in document.features {
        let polygon = feature.geometry;
        if polygon.kind != "Polygon" {
            return Err("expected land polygon".into());
        }
        for ring in polygon.coordinates {
            if ring.len() < 4 || ring.first() != ring.last() {
                return Err("open land ring".into());
            }
            edges.extend(ring.array_windows::<2>().copied());
        }
    }
    let mut mask = vec![0_u8; usize::from(WIDTH) * usize::from(HEIGHT)];
    let mut crossings = Vec::new();
    for y in 0..HEIGHT * SAMPLES {
        let lat = 90.0 - (f64::from(y) + 0.5) * 180.0 / f64::from(HEIGHT * SAMPLES);
        crossings.clear();
        for &[[a, b], [c, d]] in &edges {
            if (b > lat) != (d > lat) {
                crossings.push(a + (lat - b) * (c - a) / (d - b));
            }
        }
        crossings.sort_by(f64::total_cmp);
        if !crossings.len().is_multiple_of(2) {
            return Err("unpaired land edge".into());
        }
        let row = usize::from(y / SAMPLES) * usize::from(WIDTH);
        let mut next = crossings.iter().peekable();
        let mut land = false;
        for x in 0..WIDTH * SAMPLES {
            let lon = (f64::from(x) + 0.5) * 360.0 / f64::from(WIDTH * SAMPLES) - 180.0;
            while next.next_if(|&&v| v <= lon).is_some() {
                land = !land;
            }
            if land {
                mask[row + usize::from(x / SAMPLES)] += 1;
            }
        }
    }
    Ok(mask)
}

fn encode(mask: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut rest = mask;
    while let Some(&sample) = rest.first() {
        let count = rest
            .iter()
            .take(usize::from(u16::MAX))
            .take_while(|&&v| v == sample)
            .count();
        encoded.extend(u16::try_from(count).unwrap_or(u16::MAX).to_le_bytes());
        encoded.push(u8::try_from(u16::from(sample) * 255 / (SAMPLES * SAMPLES)).unwrap_or(255));
        rest = &rest[count..];
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_in_mask_matches_the_pinned_conversion() -> Result<(), String> {
        let mask = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sigy/assets/ne_110m_land.rle");
        assert_eq!(
            crate::vendor::hash_file(&mask)?,
            "c7b9d96cef142a2b12f8411d633cbe50c76b1c1696c8547f9680cb40cab8ebf4"
        );
        Ok(())
    }

    #[test]
    fn scan_conversion_respects_holes_and_splits_long_runs() -> Result<(), String> {
        let land = Polygon {
            kind: "Polygon".into(),
            coordinates: vec![
                vec![
                    [-80., -40.],
                    [80., -40.],
                    [80., 40.],
                    [-80., 40.],
                    [-80., -40.],
                ],
                vec![[-5., -5.], [-5., 5.], [5., 5.], [5., -5.], [-5., -5.]],
            ],
        };
        let mask = render(Document {
            features: vec![Feature { geometry: land }],
        })?;
        let equator = usize::from(HEIGHT / 2) * usize::from(WIDTH);
        assert_eq!(mask[equator], 0);
        assert_eq!(mask[equator + 1024], 0);
        assert_eq!(mask[equator + 1124], 16);
        assert!(mask.iter().any(|&v| (1..16).contains(&v)));
        assert_eq!(encode(&vec![16; 65536]), [255, 255, 255, 1, 0, 255]);
        Ok(())
    }
}
