//! Bounded XML `<urlset>`, `<sitemapindex>`, and Google News sitemap parser (#13).

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    news::feed::decode_entities,
    podcast::{parse_pub_date, parse_rfc3339, resolve_http_url},
};

const MAX_DEPTH: u32 = 32;
const MAX_ENTRIES: usize = 500;
const MAX_SITEMAP_BYTES: usize = 8 * 1024 * 1024;
const XINCLUDE_NS_LOWER: &str = "http://www.w3.org/2001/xinclude";

/// Whether the parsed document listed sub-sitemaps or article URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SitemapKind {
    Urlset,
    Index,
}

/// One parsed `<url>` entry from a standard or Google News sitemap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SitemapEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lastmod_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news_publication_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news_title: Option<String>,
}

impl SitemapEntry {
    /// Effective modification timestamp (`<lastmod>`, falling back to `<news:publication_date>`).
    #[must_use]
    pub const fn effective_lastmod_ms(&self) -> Option<i64> {
        match self.lastmod_ms {
            Some(ts) => Some(ts),
            None => self.news_publication_ms,
        }
    }
}

/// Bounded sitemap parse output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSitemap {
    pub kind: SitemapKind,
    pub urls: Vec<SitemapEntry>,
    pub sub_sitemaps: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    Loc,
    Lastmod,
    NewsPubDate,
    NewsTitle,
}

struct SitemapState<'a> {
    base: Option<&'a reqwest::Url>,
    kind: Option<SitemapKind>,
    stack: Vec<String>,
    urls: Vec<SitemapEntry>,
    sub_sitemaps: Vec<String>,
    truncated: bool,
    in_block: bool,
    loc: String,
    lastmod: String,
    news_date: String,
    news_title: String,
    capture: Option<Capture>,
}

impl SitemapState<'_> {
    fn handle_tag(&mut self, tag_inner: &str) -> Result<()> {
        if let Some(name) = tag_inner.strip_prefix('/') {
            let top = self
                .stack
                .pop()
                .ok_or(Error::InvalidInput("unexpected closing tag"))?;
            if top != name.trim() {
                return Err(Error::InvalidInput("mismatched closing tag"));
            }
            self.capture = None;
            let local = top.split_once(':').map_or(top.as_str(), |(_, l)| l);
            if self.in_block
                && ((self.kind == Some(SitemapKind::Urlset) && local == "url")
                    || (self.kind == Some(SitemapKind::Index) && local == "sitemap"))
            {
                self.in_block = false;
                self.commit_block();
            }
            return Ok(());
        }
        let empty = tag_inner.ends_with('/');
        let qname = tag_inner
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .ok_or(Error::InvalidInput("empty XML tag name"))?;
        let local = qname.split_once(':').map_or(qname, |(_, l)| l);
        if self.stack.is_empty() {
            self.kind = match local {
                "urlset" => Some(SitemapKind::Urlset),
                "sitemapindex" => Some(SitemapKind::Index),
                _ => return Err(Error::InvalidInput("document is not a sitemap")),
            };
        }
        if self.stack.len() + 1 > MAX_DEPTH as usize {
            return Err(Error::InvalidInput("sitemap exceeded depth limit"));
        }
        if !empty {
            self.stack.push(qname.to_owned());
            if (self.kind == Some(SitemapKind::Urlset) && local == "url")
                || (self.kind == Some(SitemapKind::Index) && local == "sitemap")
            {
                self.in_block = true;
                self.loc.clear();
                self.lastmod.clear();
                self.news_date.clear();
                self.news_title.clear();
            } else if self.in_block {
                self.capture = match local {
                    "loc" => Some(Capture::Loc),
                    "lastmod" => Some(Capture::Lastmod),
                    "publication_date" => Some(Capture::NewsPubDate),
                    "title" => Some(Capture::NewsTitle),
                    _ => None,
                };
            }
        }
        Ok(())
    }

    fn append_field(&mut self, val: &str) {
        let slot = match self.capture {
            Some(Capture::Loc) => &mut self.loc,
            Some(Capture::Lastmod) => &mut self.lastmod,
            Some(Capture::NewsPubDate) => &mut self.news_date,
            Some(Capture::NewsTitle) => &mut self.news_title,
            None => return,
        };
        if slot.len() < 2048 {
            slot.push_str(val);
        }
    }

    fn commit_block(&mut self) {
        let Some(resolved) = resolve_http_url(self.loc.trim(), self.base) else {
            return;
        };
        match self.kind {
            Some(SitemapKind::Index) => {
                if self.sub_sitemaps.len() >= MAX_ENTRIES {
                    self.truncated = true;
                } else {
                    self.sub_sitemaps.push(resolved);
                }
            }
            Some(SitemapKind::Urlset) => {
                if self.urls.len() >= MAX_ENTRIES {
                    self.truncated = true;
                } else {
                    let lastmod_ms = parse_ts(self.lastmod.trim());
                    let news_publication_ms = parse_ts(self.news_date.trim());
                    let title_clean = self.news_title.trim();
                    self.urls.push(SitemapEntry {
                        url: resolved,
                        lastmod_ms,
                        news_publication_ms,
                        news_title: (!title_clean.is_empty()).then(|| title_clean.to_owned()),
                    });
                }
            }
            None => {}
        }
    }
}

/// Parse one `<urlset>` or `<sitemapindex>` XML document under hostile-XML bounds.
///
/// # Errors
/// Rejects DTDs, external entities, `XInclude`, NUL bytes, depth > 32, and non-sitemap roots.
pub fn parse_sitemap(document: &str, base: Option<&reqwest::Url>) -> Result<ParsedSitemap> {
    if document.len() > MAX_SITEMAP_BYTES || document.as_bytes().contains(&0) {
        return Err(Error::InvalidInput("sitemap exceeded byte limit"));
    }
    let clean = document.strip_prefix('\u{feff}').unwrap_or(document);
    let lower = clean.to_ascii_lowercase();
    if lower.contains("<!doctype")
        || lower.contains("<!entity")
        || lower.contains("xi:include")
        || lower.contains(XINCLUDE_NS_LOWER)
    {
        return Err(Error::InvalidInput(
            "sitemap rejected DTD, entity, or XInclude",
        ));
    }

    let mut st = SitemapState {
        base,
        kind: None,
        stack: Vec::new(),
        urls: Vec::new(),
        sub_sitemaps: Vec::new(),
        truncated: false,
        in_block: false,
        loc: String::new(),
        lastmod: String::new(),
        news_date: String::new(),
        news_title: String::new(),
        capture: None,
    };

    let mut idx = 0usize;
    while idx < clean.len() {
        let rest = &clean[idx..];
        if rest.starts_with("<?") {
            let end = rest
                .find("?>")
                .ok_or(Error::InvalidInput("unterminated PI"))?;
            idx += end + 2;
        } else if let Some(comment_rest) = rest.strip_prefix("<!--") {
            let end = comment_rest
                .find("-->")
                .ok_or(Error::InvalidInput("unterminated comment"))?;
            idx += 7 + end;
        } else if let Some(cdata_rest) = rest.strip_prefix("<![CDATA[") {
            let end = cdata_rest
                .find("]]>")
                .ok_or(Error::InvalidInput("unterminated CDATA"))?;
            st.append_field(&cdata_rest[..end]);
            idx += 12 + end;
        } else if rest.starts_with('<') {
            let close_gt = rest
                .find('>')
                .ok_or(Error::InvalidInput("unterminated XML tag"))?;
            st.handle_tag(rest[1..close_gt].trim())?;
            idx += close_gt + 1;
        } else {
            let next_lt = rest.find('<').unwrap_or(rest.len());
            let decoded = decode_entities(&rest[..next_lt])?;
            st.append_field(&decoded);
            idx += next_lt;
        }
    }

    let parsed_kind = st
        .kind
        .ok_or(Error::InvalidInput("document is not a sitemap"))?;
    if !st.stack.is_empty() {
        return Err(Error::InvalidInput("unclosed XML tags in sitemap"));
    }
    Ok(ParsedSitemap {
        kind: parsed_kind,
        urls: st.urls,
        sub_sitemaps: st.sub_sitemaps,
        truncated: st.truncated,
    })
}

/// Filter sitemap entries to only new or updated entries after `last_seen_lastmod_ms`.
#[must_use]
pub fn filter_new_or_updated(
    entries: &[SitemapEntry],
    last_seen_lastmod_ms: Option<i64>,
) -> Vec<&SitemapEntry> {
    let Some(cutoff) = last_seen_lastmod_ms else {
        return entries.iter().collect();
    };
    entries
        .iter()
        .filter(|entry| entry.effective_lastmod_ms().is_none_or(|ts| ts > cutoff))
        .collect()
}

fn parse_ts(raw: &str) -> Option<i64> {
    if raw.is_empty() {
        return None;
    }
    parse_rfc3339(raw)
        .or_else(|| parse_pub_date(raw))
        .or_else(|| {
            (raw.len() == 10)
                .then(|| parse_rfc3339(&format!("{raw}T00:00:00Z")))
                .flatten()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn parses_news_sitemap_index_and_filters_by_lastmod() -> TestResult {
        let base = reqwest::Url::parse("https://news.example/sitemap.xml")?;
        let index_xml = r#"<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
  <sitemap><loc>/sitemap-2026-12.xml</loc></sitemap>
</sitemapindex>"#;
        let index = parse_sitemap(index_xml, Some(&base))?;
        assert_eq!(index.kind, SitemapKind::Index);
        assert_eq!(
            index.sub_sitemaps,
            vec!["https://news.example/sitemap-2026-12.xml"]
        );

        let news_xml = r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:news="http://www.google.com/schemas/sitemap-news/0.9">
  <url>
    <loc>/story/old</loc>
    <lastmod>2026-12-20T00:00:00Z</lastmod>
  </url>
  <url>
    <loc>/story/new</loc>
    <lastmod>2026-12-22T12:00:00Z</lastmod>
    <news:news>
      <news:publication_date>2026-12-22T11:30:00Z</news:publication_date>
      <news:title>Canal Notice</news:title>
    </news:news>
  </url>
</urlset>"#;
        let urlset = parse_sitemap(news_xml, Some(&base))?;
        assert_eq!(urlset.kind, SitemapKind::Urlset);
        assert_eq!(urlset.urls.len(), 2);
        let cutoff = parse_rfc3339("2026-12-21T00:00:00Z").ok_or("cutoff")?;
        let filtered = filter_new_or_updated(&urlset.urls, Some(cutoff));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].url, "https://news.example/story/new");
        assert_eq!(filtered[0].news_title.as_deref(), Some("Canal Notice"));
        Ok(())
    }

    #[test]
    fn rejects_xinclude_namespace_regardless_of_prefix_or_case() {
        let hostile = r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
  <include xmlns="http://www.w3.org/2001/XInclude" href="file:///etc/passwd"/>
</urlset>"#;
        assert!(parse_sitemap(hostile, None).is_err());
    }
}
