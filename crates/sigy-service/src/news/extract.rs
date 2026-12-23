//! Bounded readable article HTML + JSON-LD extraction and same-origin depth-1 listing links (#13).
//!
//! Stores only what an anonymous client receives, marks paywalled/metered pages `Partial`,
//! marks empty script-gated pages `Unsupported`, and performs zero script execution or UA spoofing.

use serde::{Deserialize, Serialize};

use crate::{
    news::{NewsExtractionState, feed::html_to_plain_text},
    podcast::{parse_pub_date, parse_rfc3339, resolve_http_url},
};

const MAX_BODY_CHARS: usize = 64 * 1024;

/// Extracted readable article fields from a fetched news page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractedArticle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_robots: Option<String>,
    pub extraction_state: NewsExtractionState,
    pub paywall_signal: bool,
}

#[derive(Default)]
struct JsonLdMeta {
    title: Option<String>,
    byline: Option<String>,
    published_ms: Option<i64>,
    updated_ms: Option<i64>,
    paywalled: bool,
}

/// Extract main text, canonical URL, title, byline, dates, and paywall state from article HTML.
#[must_use]
pub fn extract_article(html: &str, page_url: Option<&reqwest::Url>) -> ExtractedArticle {
    let meta_robots = find_meta(html, "name", "robots");
    let canonical_raw = find_link_href(html, "canonical");
    let canonical_url = canonical_raw
        .as_deref()
        .and_then(|u| resolve_http_url(u, page_url))
        .or_else(|| page_url.map(|u| u.as_str().to_owned()));

    let ld = parse_json_ld(html);
    let title = ld
        .title
        .or_else(|| find_meta(html, "property", "og:title"))
        .or_else(|| extract_tag_text(html, "title"))
        .or_else(|| extract_tag_text(html, "h1"));
    let byline = ld.byline.or_else(|| find_meta(html, "name", "author"));
    let published_ms = ld.published_ms.or_else(|| {
        find_meta(html, "property", "article:published_time")
            .and_then(|raw| parse_rfc3339(raw.trim()).or_else(|| parse_pub_date(raw.trim())))
    });
    let updated_ms = ld.updated_ms.or_else(|| {
        find_meta(html, "property", "article:modified_time")
            .and_then(|raw| parse_rfc3339(raw.trim()).or_else(|| parse_pub_date(raw.trim())))
    });

    let body_source = extract_tag_html(html, "article")
        .or_else(|| extract_tag_html(html, "main"))
        .unwrap_or_else(|| extract_paragraphs_html(html));
    let mut text = html_to_plain_text(&strip_nav_boilerplate(&body_source));
    if text.len() > MAX_BODY_CHARS {
        let mut cut = MAX_BODY_CHARS;
        while !text.is_char_boundary(cut) {
            cut = cut.saturating_sub(1);
        }
        text.truncate(cut);
    }

    let lower = html.to_ascii_lowercase();
    let paywall_signal = ld.paywalled
        || lower.contains("paywall")
        || lower.contains("subscribe to continue reading");
    let js_gate_only = text.trim().is_empty()
        && (lower.contains("enable javascript") || lower.contains("please turn on javascript"));

    let extraction_state = if js_gate_only || text.trim().is_empty() {
        NewsExtractionState::Unsupported
    } else if paywall_signal {
        NewsExtractionState::Partial
    } else {
        NewsExtractionState::Full
    };

    ExtractedArticle {
        canonical_url,
        title,
        byline,
        published_ms,
        updated_ms,
        text,
        meta_robots,
        extraction_state,
        paywall_signal,
    }
}

/// Collect depth-1 same-origin article links from a listing page matching optional URL prefix.
#[must_use]
pub fn extract_same_origin_listing_links(
    html: &str,
    page_url: &reqwest::Url,
    allowed_origin: &str,
    article_prefix: Option<&str>,
    max_links: usize,
) -> Vec<String> {
    let mut links = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while pos < html.len() && links.len() < max_links {
        let Some(off) = lower[pos..].find("<a ") else {
            break;
        };
        let tag_start = pos + off;
        let Some(gt) = html[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..=(tag_start + gt)];
        pos = tag_start + gt + 1;
        let Some(href) = read_attr_ci(tag, "href") else {
            continue;
        };
        let Some(resolved) = resolve_http_url(&href, Some(page_url)) else {
            continue;
        };
        let Ok(parsed) = reqwest::Url::parse(&resolved) else {
            continue;
        };
        if parsed.origin().ascii_serialization() != allowed_origin {
            continue;
        }
        if let Some(prefix) = article_prefix
            && !resolved.starts_with(prefix)
        {
            continue;
        }
        if !links.contains(&resolved) {
            links.push(resolved);
        }
    }
    links
}

fn parse_json_ld(html: &str) -> JsonLdMeta {
    let mut meta = JsonLdMeta::default();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(off) = lower[pos..].find("<script") {
        let start = pos + off;
        let Some(gt) = html[start..].find('>') else {
            break;
        };
        let open = &html[start..=(start + gt)];
        let after_open = start + gt + 1;
        let Some(close_off) = lower[after_open..].find("</script>") else {
            break;
        };
        pos = after_open + close_off + 9;
        let Some(ty) = read_attr_ci(open, "type") else {
            continue;
        };
        if !ty.eq_ignore_ascii_case("application/ld+json") {
            continue;
        }
        let body = html[after_open..after_open + close_off].trim();
        let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
            continue;
        };
        if meta.title.is_none() {
            meta.title = val
                .get("headline")
                .and_then(serde_json::Value::as_str)
                .map(|s| s.trim().to_owned());
        }
        if meta.byline.is_none() {
            meta.byline = extract_author(&val);
        }
        if meta.published_ms.is_none() {
            meta.published_ms = val
                .get("datePublished")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| parse_rfc3339(s.trim()).or_else(|| parse_pub_date(s.trim())));
        }
        if meta.updated_ms.is_none() {
            meta.updated_ms = val
                .get("dateModified")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| parse_rfc3339(s.trim()).or_else(|| parse_pub_date(s.trim())));
        }
        if val
            .get("isAccessibleForFree")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            meta.paywalled = true;
        }
    }
    meta
}

fn extract_author(val: &serde_json::Value) -> Option<String> {
    match val.get("author")? {
        serde_json::Value::String(s) => Some(s.trim().to_owned()),
        serde_json::Value::Object(map) => map
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().to_owned()),
        serde_json::Value::Array(items) => items.first().and_then(|item| {
            item.as_str()
                .or_else(|| item.get("name").and_then(serde_json::Value::as_str))
                .map(|s| s.trim().to_owned())
        }),
        _ => None,
    }
}

fn strip_nav_boilerplate(raw: &str) -> String {
    let mut out = raw.to_owned();
    for tag in ["nav", "header", "footer", "aside"] {
        out = remove_tag_blocks(&out, tag);
    }
    out
}

fn remove_tag_blocks(raw: &str, tag: &str) -> String {
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let lower = raw.to_ascii_lowercase();
    let mut result = String::with_capacity(raw.len());
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(off) = lower[pos..].find(&open_pat) else {
            result.push_str(&raw[pos..]);
            break;
        };
        let abs = pos + off;
        let next_ch = lower.as_bytes().get(abs + open_pat.len()).copied();
        if !matches!(next_ch, Some(b'>' | b' ' | b'\n' | b'\t' | b'\r')) {
            result.push_str(&raw[pos..abs + open_pat.len()]);
            pos = abs + open_pat.len();
            continue;
        }
        result.push_str(&raw[pos..abs]);
        if let Some(close_off) = lower[abs..].find(&close_pat) {
            pos = abs + close_off + close_pat.len();
        } else {
            break;
        }
    }
    result
}

fn extract_paragraphs_html(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut pos = 0usize;
    while let Some(off) = lower[pos..].find("<p") {
        let start = pos + off;
        let Some(gt) = html[start..].find('>') else {
            break;
        };
        let body_start = start + gt + 1;
        let Some(close_off) = lower[body_start..].find("</p>") else {
            break;
        };
        out.push_str(&html[body_start..body_start + close_off]);
        out.push('\n');
        pos = body_start + close_off + 4;
    }
    out
}

fn extract_tag_html(html: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let lower = html.to_ascii_lowercase();
    let start = lower.find(&open)?;
    let gt = html[start..].find('>')?;
    let body_start = start + gt + 1;
    let close_off = lower[body_start..].find(&close)?;
    Some(html[body_start..body_start + close_off].to_owned())
}

fn extract_tag_text(html: &str, tag: &str) -> Option<String> {
    let inner = extract_tag_html(html, tag)?;
    let clean = html_to_plain_text(&inner);
    (!clean.is_empty()).then_some(clean)
}

fn find_meta(html: &str, attr_key: &str, attr_val: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(off) = lower[pos..].find("<meta") {
        let start = pos + off;
        let gt = html[start..].find('>')?;
        let tag = &html[start..=(start + gt)];
        pos = start + gt + 1;
        if read_attr_ci(tag, attr_key).is_some_and(|v| v.eq_ignore_ascii_case(attr_val)) {
            return read_attr_ci(tag, "content");
        }
    }
    None
}

fn find_link_href(html: &str, rel_val: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(off) = lower[pos..].find("<link") {
        let start = pos + off;
        let gt = html[start..].find('>')?;
        let tag = &html[start..=(start + gt)];
        pos = start + gt + 1;
        if read_attr_ci(tag, "rel").is_some_and(|v| v.eq_ignore_ascii_case(rel_val)) {
            return read_attr_ci(tag, "href");
        }
    }
    None
}

fn read_attr_ci(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut idx = 0usize;
    while let Some(off) = lower[idx..].find(&needle) {
        let abs = idx + off;
        let prev_ok = abs == 0
            || lower.as_bytes()[abs - 1].is_ascii_whitespace()
            || lower.as_bytes()[abs - 1] == b'<';
        if !prev_ok {
            idx = abs + needle.len();
            continue;
        }
        let rest = &tag[abs + needle.len()..];
        let quote = rest.chars().next()?;
        if quote == '"' || quote == '\'' {
            let inner = &rest[1..];
            let end = inner.find(quote)?;
            return Some(inner[..end].to_owned());
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        return Some(rest[..end].trim_end_matches('>').to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn extracts_json_ld_paywall_partial_and_same_origin_links() -> TestResult {
        let url = reqwest::Url::parse("https://news.example/local/flood")?;
        let html = r#"<html><head>
<link rel="canonical" href="/local/flood-2026">
<meta name="robots" content="index, noarchive">
<script type="application/ld+json">
{"headline":"County Canal Release","author":{"name":"J. reporter"},"datePublished":"2026-12-22T09:00:00Z","isAccessibleForFree":false}
</script>
</head><body>
<nav><a href="/about">About</a></nav>
<article><p>County officials opened gate two before noon.</p><p class="paywall">Subscribe to continue reading.</p></article>
<a href="/local/update-2">Next</a>
<a href="https://offsite.invalid/ad">Ad</a>
</body></html>"#;
        let art = extract_article(html, Some(&url));
        assert_eq!(
            art.canonical_url.as_deref(),
            Some("https://news.example/local/flood-2026")
        );
        assert_eq!(art.title.as_deref(), Some("County Canal Release"));
        assert_eq!(art.byline.as_deref(), Some("J. reporter"));
        assert_eq!(art.extraction_state, NewsExtractionState::Partial);
        assert!(art.paywall_signal);
        assert_eq!(art.meta_robots.as_deref(), Some("index, noarchive"));
        assert!(art.text.contains("County officials opened gate two"));

        let links = extract_same_origin_listing_links(
            html,
            &url,
            "https://news.example",
            Some("https://news.example/local/"),
            16,
        );
        assert_eq!(links, vec!["https://news.example/local/update-2"]);
        Ok(())
    }
}
