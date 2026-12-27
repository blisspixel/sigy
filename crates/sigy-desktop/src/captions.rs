use std::fmt::Write;

fn stamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

/// Portable subtitles for the loaded source page only. Keep the evidence
/// and precise media clocks in the library, outside the clipboard.
pub(crate) fn webvtt<'a>(
    cues: impl IntoIterator<Item = (u32, u64, u64, &'a str)>,
) -> Result<String, &'static str> {
    let mut output = "WEBVTT\n\n".to_owned();
    let mut previous = None;
    for (ordinal, start, end, text) in cues {
        if end <= start || previous.is_some_and(|time| start < time) || text.trim().is_empty() {
            return Err("Cannot export empty, reversed or unordered cues.");
        }
        previous = Some(start);
        let escaped = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\0', "\u{fffd}");
        writeln!(
            output,
            "{ordinal}\n{} --> {}\n{escaped}\n",
            stamp(start / 1000),
            stamp(end.div_ceil(1000))
        )
        .map_err(|_| "Could not format captions.")?;
    }
    previous
        .map(|_| output)
        .ok_or("No source cues on this page.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captions_are_plain_text_with_positive_millisecond_intervals() -> Result<(), &'static str> {
        let value = webvtt([(7, 3_600_123_456, 3_600_123_457, "Habari\n\n<b> & -->")])?;
        assert_eq!(
            value,
            "WEBVTT\n\n7\n01:00:00.123 --> 01:00:00.124\nHabari &lt;b&gt; &amp; --&gt;\n\n"
        );
        assert!(webvtt([]).is_err());
        assert!(webvtt([(0, 1, 1, "bad")]).is_err());
        assert!(webvtt([(1, 2, 3, "a"), (2, 1, 2, "b")]).is_err());
        Ok(())
    }
}
