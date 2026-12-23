//! Bounded RSS 2.0 and Atom news feed parser + allowlist HTML-to-text scrubber (#13).
//!
//! Enforces Decision 0018 limits: max depth 32, max 500 items, max 8 MiB document,
//! zero DTD/external entities/`XInclude`, and relative link resolution against response base URL.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    news::NewsItemIdentityKind,
    podcast::{document_sha256, parse_pub_date, parse_rfc3339, resolve_http_url},
    sources::unsafe_display,
};

const MAX_DEPTH: u32 = 32;
const MAX_ITEMS: usize = 500;
const MAX_FEED_BYTES: usize = 8 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const CONTENT_NS: &str = "http://purl.org/rss/1.0/modules/content/";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const XINCLUDE_NS: &str = "http://www.w3.org/2001/XInclude";

/// One parsed RSS 2.0 or Atom news item with separate Atom/RSS text fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParsedNewsItem {
    pub identity_key: String,
    pub identity_kind: NewsItemIdentityKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    pub summary_text: String,
    pub body_text: String,
}

/// Complete bounded result from parsing one RSS 2.0 or Atom news document.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedNewsFeed {
    pub feed_language: Option<String>,
    pub feed_rights: Option<String>,
    pub items: Vec<ParsedNewsItem>,
    pub truncated: bool,
    pub skipped: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Rss,
    Atom,
    Channel,
    Item,
    Entry,
    Title,
    GuidOrId,
    Link,
    PubDate,
    Published,
    Updated,
    SummaryOrDescription,
    ContentEncoded,
    Author,
    AuthorName,
    Rights,
    Language,
    Other,
}

#[derive(Clone, Copy)]
enum CaptureField {
    Title,
    GuidOrId,
    LinkText,
    PubDate,
    Published,
    Updated,
    Summary,
    Body,
    Author,
    Rights,
    FeedLanguage,
    FeedRights,
}

struct Namespace {
    depth: u32,
    prefix: String,
    uri: String,
}

#[derive(Default)]
struct ItemBuild {
    title: String,
    guid: String,
    link: String,
    pub_date: String,
    published: String,
    updated: String,
    summary: String,
    body: String,
    author: String,
    rights: String,
}

struct FeedParser<'a> {
    input: &'a str,
    index: usize,
    depth: u32,
    namespaces: Vec<Namespace>,
    stack: Vec<(String, TagKind)>,
    base: Option<&'a reqwest::Url>,
    feed: ParsedNewsFeed,
    item: Option<ItemBuild>,
    seen: HashSet<String>,
    capture: Option<(CaptureField, u32)>,
    saw_root: bool,
}

/// Parse one RSS 2.0 or Atom document under strict hostile-XML bounds.
///
/// # Errors
/// Rejects DTDs, entities, `XInclude`, NUL bytes, > 8 MiB documents, depth > 32, and malformed roots.
pub fn parse_news_feed(document: &str, base: Option<&reqwest::Url>) -> Result<ParsedNewsFeed> {
    if document.len() > MAX_FEED_BYTES || document.as_bytes().contains(&0) {
        return Err(Error::InvalidInput("news feed exceeded parser limits"));
    }
    let mut parser = FeedParser {
        input: document,
        index: 0,
        depth: 0,
        namespaces: Vec::new(),
        stack: Vec::new(),
        base,
        feed: ParsedNewsFeed::default(),
        item: None,
        seen: HashSet::new(),
        capture: None,
        saw_root: false,
    };
    parser.run()
}

impl FeedParser<'_> {
    fn run(&mut self) -> Result<ParsedNewsFeed> {
        if self.input.starts_with('\u{feff}') {
            self.index = '\u{feff}'.len_utf8();
        }
        self.skip_space();
        if self.input[self.index..].starts_with("<?xml") {
            self.skip_declaration()?;
        }
        while self.index < self.input.len() {
            if self.capture.is_none() {
                self.skip_space();
            }
            if self.index >= self.input.len() {
                break;
            }
            if self.input[self.index..].starts_with("<![CDATA[") {
                self.consume_cdata()?;
            } else if self.input[self.index..].starts_with("<?") {
                self.skip_pi()?;
            } else if self.input[self.index..].starts_with("<!--") {
                self.skip_comment()?;
            } else if self.input[self.index..].starts_with('<') {
                self.element()?;
            } else if self.saw_root && self.stack.is_empty() {
                return Err(Error::InvalidInput("news document is not RSS 2.0 or Atom"));
            } else {
                self.consume_text()?;
            }
        }
        if !self.saw_root || !self.stack.is_empty() {
            return Err(Error::InvalidInput("news document is not RSS 2.0 or Atom"));
        }
        Ok(std::mem::take(&mut self.feed))
    }

    fn skip_declaration(&mut self) -> Result<()> {
        let end = self.input[self.index..]
            .find("?>")
            .ok_or(Error::InvalidInput("malformed XML declaration"))?;
        let body = &self.input[self.index + 5..self.index + end];
        self.index += end + 2;
        if body.contains("<!") {
            return Err(Error::InvalidInput("news document contains a DTD"));
        }
        Ok(())
    }

    fn element(&mut self) -> Result<()> {
        if self.saw_root && self.stack.is_empty() {
            return Err(Error::InvalidInput("unexpected trailing XML root"));
        }
        let rest = &self.input[self.index..];
        if rest.starts_with("<!") {
            return Err(Error::InvalidInput(
                "news document contains a DTD or entity",
            ));
        }
        self.index += 1;
        let closing = self.consume('/');
        let qname = self.read_name()?;
        if closing {
            self.skip_space();
            if !self.consume('>') {
                return Err(Error::InvalidInput("unclosed XML end tag"));
            }
            return self.close(&qname);
        }
        let (attrs, empty) = self.read_attributes()?;
        self.open(&qname, &attrs, empty)
    }

    fn open(&mut self, raw: &str, attrs: &[(String, String)], empty: bool) -> Result<()> {
        self.depth = self
            .depth
            .checked_add(1)
            .ok_or(Error::InvalidInput("news XML depth overflow"))?;
        if self.depth > MAX_DEPTH {
            return Err(Error::InvalidInput("news document exceeded depth limit"));
        }
        self.push_namespaces(attrs)?;
        let (uri, local) = self.resolve(raw)?;
        if uri == XINCLUDE_NS || raw == "xi:include" {
            return Err(Error::InvalidInput("news document contains XInclude"));
        }
        let mut kind = classify_tag(&uri, &local);
        if kind == TagKind::Entry {
            kind = if self.item.is_none() && self.inside(TagKind::Atom) {
                TagKind::Item
            } else {
                TagKind::Other
            };
        } else if kind == TagKind::Item && (self.item.is_some() || !self.inside(TagKind::Channel)) {
            kind = TagKind::Other;
        }
        self.prepare(kind, attrs)?;
        self.stack.push((raw.to_owned(), kind));
        if empty {
            self.close(raw)?;
        }
        Ok(())
    }

    fn prepare(&mut self, kind: TagKind, attrs: &[(String, String)]) -> Result<()> {
        match kind {
            TagKind::Rss => {
                if self.saw_root || !attrs.iter().any(|(k, v)| k == "version" && v == "2.0") {
                    return Err(Error::InvalidInput("expected RSS 2.0 root"));
                }
                self.saw_root = true;
            }
            TagKind::Atom => {
                if self.saw_root {
                    return Err(Error::InvalidInput("duplicate feed root"));
                }
                self.saw_root = true;
            }
            TagKind::Item
                if self.item.is_none()
                    && (self.inside(TagKind::Channel) || self.inside(TagKind::Atom)) =>
            {
                self.item = Some(ItemBuild::default());
            }
            _ if self.item.is_some() => self.prepare_item_child(kind, attrs),
            TagKind::Language => self.capture = Some((CaptureField::FeedLanguage, self.depth)),
            TagKind::Rights => self.capture = Some((CaptureField::FeedRights, self.depth)),
            _ => {}
        }
        Ok(())
    }

    fn prepare_item_child(&mut self, kind: TagKind, attrs: &[(String, String)]) {
        if kind == TagKind::Link && self.stack.last().is_some_and(|(_, k)| *k == TagKind::Item) {
            if let Some(href) = attrs
                .iter()
                .find(|(k, _)| k == "href")
                .map(|(_, v)| v.as_str())
            {
                let rel = attrs
                    .iter()
                    .find(|(k, _)| k == "rel")
                    .map_or("alternate", |(_, v)| v.as_str());
                if matches!(rel, "alternate" | "")
                    && let Some(resolved) = resolve_http_url(href, self.base)
                    && let Some(item) = self.item.as_mut()
                    && item.link.is_empty()
                {
                    item.link = resolved;
                }
            } else {
                self.capture = Some((CaptureField::LinkText, self.depth));
            }
            return;
        }
        if self.capture.is_some() {
            return;
        }
        let field = match kind {
            TagKind::Title => Some(CaptureField::Title),
            TagKind::GuidOrId => Some(CaptureField::GuidOrId),
            TagKind::PubDate => Some(CaptureField::PubDate),
            TagKind::Published => Some(CaptureField::Published),
            TagKind::Updated => Some(CaptureField::Updated),
            TagKind::SummaryOrDescription => Some(CaptureField::Summary),
            TagKind::ContentEncoded => Some(CaptureField::Body),
            TagKind::Author | TagKind::AuthorName => Some(CaptureField::Author),
            TagKind::Rights => Some(CaptureField::Rights),
            _ => None,
        };
        if let Some(f) = field {
            self.capture = Some((f, self.depth));
        }
    }

    fn close(&mut self, raw: &str) -> Result<()> {
        let (opened, kind) = self
            .stack
            .pop()
            .ok_or(Error::InvalidInput("unexpected closing XML tag"))?;
        if opened != raw {
            return Err(Error::InvalidInput("mismatched closing XML tag"));
        }
        if kind == TagKind::Item && self.item.is_some() {
            self.finish_item();
        }
        if self.capture.is_some_and(|(_, d)| d == self.depth) {
            self.capture = None;
        }
        while self
            .namespaces
            .last()
            .is_some_and(|ns| ns.depth == self.depth)
        {
            self.namespaces.pop();
        }
        self.depth = self.depth.saturating_sub(1);
        Ok(())
    }

    fn finish_item(&mut self) {
        let Some(item) = self.item.take() else {
            return;
        };
        let publisher_id = non_empty_trimmed(&item.guid, 1024);
        let canonical_url = resolve_http_url(&item.link, self.base);
        let published_ms = parse_rfc3339_or_pub(item.published.trim())
            .or_else(|| parse_rfc3339_or_pub(item.pub_date.trim()));
        let updated_ms = parse_rfc3339_or_pub(item.updated.trim());
        let event_time = published_ms.or(updated_ms);
        let (identity_key, identity_kind) = if let Some(pid) = &publisher_id {
            (hash_id("guid", pid), NewsItemIdentityKind::PublisherGuid)
        } else if let (Some(link), Some(ts)) = (&canonical_url, event_time) {
            (
                hash_id("link_time", &format!("{link}\0{ts}")),
                NewsItemIdentityKind::DerivedLinkTime,
            )
        } else {
            self.feed.skipped = self.feed.skipped.saturating_add(1);
            return;
        };
        if !self.seen.insert(identity_key.clone()) {
            return;
        }
        if self.feed.items.len() >= MAX_ITEMS {
            self.feed.truncated = true;
            return;
        }
        let summary_text = html_to_plain_text(&item.summary);
        let body_raw = html_to_plain_text(&item.body);
        let body_text = if body_raw.is_empty() {
            summary_text.clone()
        } else {
            body_raw
        };
        let title = non_empty_trimmed(&html_to_plain_text(&item.title), 512);
        let author = non_empty_trimmed(&html_to_plain_text(&item.author), 256);
        let rights = non_empty_trimmed(&html_to_plain_text(&item.rights), 256)
            .or_else(|| self.feed.feed_rights.clone());
        self.feed.items.push(ParsedNewsItem {
            identity_key,
            identity_kind,
            publisher_id,
            canonical_url,
            title,
            author,
            rights,
            language_hint: self.feed.feed_language.clone(),
            published_ms,
            updated_ms,
            summary_text,
            body_text,
        });
    }

    fn consume_cdata(&mut self) -> Result<()> {
        self.index += 9;
        let end = self.input[self.index..]
            .find("]]>")
            .ok_or(Error::InvalidInput("unterminated CDATA section"))?;
        let text = &self.input[self.index..self.index + end];
        self.index += end + 3;
        self.append_captured(text);
        Ok(())
    }

    fn consume_text(&mut self) -> Result<()> {
        let start = self.index;
        while self.index < self.input.len() && !self.input[self.index..].starts_with('<') {
            let ch = self.next_char()?;
            if ch == '&' {
                self.skip_entity_span()?;
            }
        }
        let raw = &self.input[start..self.index];
        let decoded = decode_entities(raw)?;
        self.append_captured(&decoded);
        Ok(())
    }

    fn skip_entity_span(&mut self) -> Result<()> {
        let rest = &self.input[self.index..];
        let semi = rest
            .find(';')
            .ok_or(Error::InvalidInput("unterminated XML entity"))?;
        if semi == 0 || semi > 16 {
            return Err(Error::InvalidInput("malformed XML entity"));
        }
        let name = &rest[..semi];
        validate_entity_name(name)?;
        self.index += semi + 1;
        Ok(())
    }

    fn append_captured(&mut self, text: &str) {
        let Some((field, _)) = self.capture else {
            return;
        };
        if matches!(field, CaptureField::FeedLanguage) {
            push_bounded(&mut self.feed.feed_language, text, 35);
            return;
        }
        if matches!(field, CaptureField::FeedRights) {
            push_bounded(&mut self.feed.feed_rights, text, 256);
            return;
        }
        let Some(item) = self.item.as_mut() else {
            return;
        };
        let target = match field {
            CaptureField::Title => &mut item.title,
            CaptureField::GuidOrId => &mut item.guid,
            CaptureField::LinkText => &mut item.link,
            CaptureField::PubDate => &mut item.pub_date,
            CaptureField::Published => &mut item.published,
            CaptureField::Updated => &mut item.updated,
            CaptureField::Summary => &mut item.summary,
            CaptureField::Body => &mut item.body,
            CaptureField::Author => &mut item.author,
            CaptureField::Rights => &mut item.rights,
            CaptureField::FeedLanguage | CaptureField::FeedRights => return,
        };
        let avail = MAX_TEXT_BYTES.saturating_sub(target.len());
        if avail > 0 {
            let take = truncate_utf8(text, avail);
            target.push_str(take);
        }
    }

    fn read_name(&mut self) -> Result<String> {
        let start = self.index;
        while self.index < self.input.len() {
            let ch = self.peek_char()?;
            if ch.is_whitespace() || matches!(ch, '>' | '/' | '=' | '"' | '\'') {
                break;
            }
            self.index += ch.len_utf8();
        }
        if self.index == start {
            return Err(Error::InvalidInput("expected XML tag name"));
        }
        Ok(self.input[start..self.index].to_owned())
    }

    fn read_attributes(&mut self) -> Result<(Vec<(String, String)>, bool)> {
        let mut out = Vec::new();
        loop {
            self.skip_space();
            if self.consume('/') {
                if !self.consume('>') {
                    return Err(Error::InvalidInput("malformed self-closing XML tag"));
                }
                return Ok((out, true));
            }
            if self.consume('>') {
                return Ok((out, false));
            }
            let name = self.read_name()?;
            self.skip_space();
            if !self.consume('=') {
                return Err(Error::InvalidInput("expected '=' in XML attribute"));
            }
            self.skip_space();
            let quote = if self.consume('"') {
                '"'
            } else if self.consume('\'') {
                '\''
            } else {
                return Err(Error::InvalidInput("unquoted XML attribute"));
            };
            let start = self.index;
            while !self.consume(quote) {
                let ch = self.next_char()?;
                if ch == '<' {
                    return Err(Error::InvalidInput("unescaped '<' in XML attribute"));
                }
            }
            let raw_val = &self.input[start..self.index - 1];
            let decoded = decode_entities(raw_val)?;
            out.push((name, decoded));
        }
    }

    fn push_namespaces(&mut self, attrs: &[(String, String)]) -> Result<()> {
        for (name, val) in attrs {
            let prefix = if name == "xmlns" {
                ""
            } else if let Some(p) = name.strip_prefix("xmlns:") {
                p
            } else {
                continue;
            };
            if prefix.len() > 64 || val.len() > 256 {
                return Err(Error::InvalidInput("XML namespace limit"));
            }
            self.namespaces.push(Namespace {
                depth: self.depth,
                prefix: prefix.to_owned(),
                uri: val.clone(),
            });
        }
        Ok(())
    }

    fn resolve(&self, qname: &str) -> Result<(String, String)> {
        let (prefix, local) = qname.split_once(':').unwrap_or(("", qname));
        if local.is_empty() || local.contains(':') {
            return Err(Error::InvalidInput("malformed XML QName"));
        }
        let uri = self
            .namespaces
            .iter()
            .rev()
            .find(|n| n.prefix == prefix)
            .map(|n| n.uri.clone());
        if !prefix.is_empty() && uri.is_none() {
            return Err(Error::InvalidInput("unbound XML namespace prefix"));
        }
        Ok((uri.unwrap_or_default(), local.to_owned()))
    }

    fn inside(&self, kind: TagKind) -> bool {
        self.stack.iter().any(|(_, k)| *k == kind)
    }

    fn skip_comment(&mut self) -> Result<()> {
        let rest = &self.input[self.index + 4..];
        let end = rest
            .find("-->")
            .ok_or(Error::InvalidInput("unterminated XML comment"))?;
        if rest[..end].contains("--") {
            return Err(Error::InvalidInput("malformed XML comment"));
        }
        self.index += 4 + end + 3;
        Ok(())
    }

    fn skip_pi(&mut self) -> Result<()> {
        let end = self.input[self.index..]
            .find("?>")
            .ok_or(Error::InvalidInput(
                "unterminated XML processing instruction",
            ))?;
        self.index += end + 2;
        Ok(())
    }

    fn skip_space(&mut self) {
        while self.index < self.input.len() {
            let Some(ch) = self.input[self.index..].chars().next() else {
                break;
            };
            if !ch.is_whitespace() {
                break;
            }
            self.index += ch.len_utf8();
        }
    }

    fn consume(&mut self, expected: char) -> bool {
        if self.input[self.index..].starts_with(expected) {
            self.index += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn peek_char(&self) -> Result<char> {
        self.input[self.index..]
            .chars()
            .next()
            .ok_or(Error::InvalidInput("unexpected end of XML"))
    }

    fn next_char(&mut self) -> Result<char> {
        let ch = self.peek_char()?;
        self.index += ch.len_utf8();
        Ok(ch)
    }
}

fn classify_tag(uri: &str, local: &str) -> TagKind {
    if uri == ATOM_NS {
        return match local {
            "feed" => TagKind::Atom,
            "entry" => TagKind::Entry,
            "title" => TagKind::Title,
            "id" => TagKind::GuidOrId,
            "link" => TagKind::Link,
            "published" => TagKind::Published,
            "updated" => TagKind::Updated,
            "summary" => TagKind::SummaryOrDescription,
            "content" => TagKind::ContentEncoded,
            "author" => TagKind::Author,
            "name" => TagKind::AuthorName,
            "rights" => TagKind::Rights,
            _ => TagKind::Other,
        };
    }
    if uri == CONTENT_NS && local == "encoded" {
        return TagKind::ContentEncoded;
    }
    if uri == DC_NS {
        return match local {
            "creator" => TagKind::Author,
            "rights" => TagKind::Rights,
            "language" => TagKind::Language,
            _ => TagKind::Other,
        };
    }
    if !uri.is_empty() {
        return TagKind::Other;
    }
    match local {
        "rss" => TagKind::Rss,
        "channel" => TagKind::Channel,
        "item" => TagKind::Item,
        "title" => TagKind::Title,
        "guid" => TagKind::GuidOrId,
        "link" => TagKind::Link,
        "pubDate" => TagKind::PubDate,
        "description" => TagKind::SummaryOrDescription,
        "author" | "managingEditor" => TagKind::Author,
        "copyright" => TagKind::Rights,
        "language" => TagKind::Language,
        _ => TagKind::Other,
    }
}

fn validate_entity_name(name: &str) -> Result<()> {
    if matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
        return Ok(());
    }
    if let Some(hex) = name.strip_prefix("#x") {
        let code = u32::from_str_radix(hex, 16)
            .map_err(|_| Error::InvalidInput("invalid hex XML entity"))?;
        if char::from_u32(code).is_none() || code == 0 {
            return Err(Error::InvalidInput("invalid XML character reference"));
        }
        return Ok(());
    }
    if let Some(dec) = name.strip_prefix('#') {
        let code: u32 = dec
            .parse()
            .map_err(|_| Error::InvalidInput("invalid decimal XML entity"))?;
        if char::from_u32(code).is_none() || code == 0 {
            return Err(Error::InvalidInput("invalid XML character reference"));
        }
        return Ok(());
    }
    Err(Error::InvalidInput("undeclared XML entity"))
}

pub(crate) fn decode_entities(raw: &str) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            return Err(Error::InvalidInput("unterminated XML entity"));
        };
        let entity = &after[..semi];
        validate_entity_name(entity)?;
        if let Some(ch) = resolve_entity_char(entity) {
            out.push(ch);
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn resolve_entity_char(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ if entity.starts_with("#x") => u32::from_str_radix(&entity[2..], 16)
            .ok()
            .and_then(char::from_u32),
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

/// Strip untrusted HTML tags conservatively, dropping script/style/noscript bodies and folding spaces.
#[must_use]
pub fn html_to_plain_text(raw: &str) -> String {
    let stripped = strip_excluded_blocks(raw);
    let mut out = String::with_capacity(stripped.len().min(MAX_TEXT_BYTES));
    let mut chars = stripped.chars().peekable();
    let mut in_tag = false;
    while let Some(ch) = chars.next() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            continue;
        }
        if ch == '<' {
            in_tag = true;
            continue;
        }
        if ch == '&' {
            let mut entity = String::new();
            let mut found_semi = false;
            for _ in 0..16 {
                if let Some(&next) = chars.peek() {
                    if next == ';' {
                        chars.next();
                        found_semi = true;
                        break;
                    }
                    if next.is_whitespace() || next == '<' {
                        break;
                    }
                    entity.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            if found_semi && let Some(decoded) = resolve_html_entity(&entity) {
                out.push(decoded);
            } else {
                out.push('&');
                out.push_str(&entity);
                if found_semi {
                    out.push(';');
                }
            }
            continue;
        }
        if unsafe_display(ch) {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    collapse_whitespace(&out)
}

fn strip_excluded_blocks(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let mut result = String::with_capacity(raw.len());
    let mut idx = 0usize;
    while idx < raw.len() {
        let next_skip = ["<script", "<style", "<noscript"]
            .into_iter()
            .filter_map(|tag| lower[idx..].find(tag).map(|off| (idx + off, tag)))
            .min_by_key(|(pos, _)| *pos);
        let Some((start, tag)) = next_skip else {
            result.push_str(&raw[idx..]);
            break;
        };
        result.push_str(&raw[idx..start]);
        let end_tag = format!("</{}", &tag[1..]);
        if let Some(close_off) = lower[start..].find(&end_tag) {
            idx = start + close_off + end_tag.len();
            if let Some(gt) = lower[idx..].find('>') {
                idx += gt + 1;
            }
        } else {
            break;
        }
    }
    result
}

fn resolve_html_entity(entity: &str) -> Option<char> {
    if let Some(c) = resolve_entity_char(entity) {
        return Some(c);
    }
    match entity {
        "nbsp" => Some(' '),
        "ndash" | "mdash" => Some('-'),
        _ => None,
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn push_bounded(slot: &mut Option<String>, text: &str, max_bytes: usize) {
    let target = slot.get_or_insert_with(String::new);
    let avail = max_bytes.saturating_sub(target.len());
    if avail > 0 {
        target.push_str(truncate_utf8(text, avail));
    }
    if let Some(cleaned) = slot.as_ref().map(|s| s.trim().to_owned()) {
        *slot = (!cleaned.is_empty()).then_some(cleaned);
    }
}

fn non_empty_trimmed(raw: &str, max_bytes: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_utf8(trimmed, max_bytes).to_owned())
    }
}

fn truncate_utf8(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while !raw.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    &raw[..end]
}

fn parse_rfc3339_or_pub(raw: &str) -> Option<i64> {
    if raw.is_empty() {
        return None;
    }
    parse_rfc3339(raw).or_else(|| parse_pub_date(raw))
}

fn hash_id(kind: &str, value: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"sigy-news-item-v1\0");
    h.update(kind.as_bytes());
    h.update(b"\0");
    h.update(value.as_bytes());
    let digest = h.finalize();
    document_sha256(&digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn parses_rss_and_atom_preserves_distinct_fields_and_drops_script_tags() -> TestResult {
        let base = reqwest::Url::parse("https://news.example/feed.xml")?;
        let rss = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <channel>
    <language>fr</language>
    <item>
      <guid>item-42</guid>
      <title>Barrage &amp; Alerte</title>
      <link>/local/42</link>
      <pubDate>Tue, 22 Dec 2026 12:00:00 GMT</pubDate>
      <dc:creator>Redaction Locale</dc:creator>
      <dc:rights>All rights reserved</dc:rights>
      <description>&lt;p&gt;Court resume&lt;/p&gt;&lt;script&gt;alert(1)&lt;/script&gt;</description>
      <content:encoded>&lt;p&gt;Texte complet local.&lt;/p&gt;</content:encoded>
    </item>
  </channel>
</rss>"#;
        let parsed = parse_news_feed(rss, Some(&base))?;
        assert_eq!(parsed.items.len(), 1);
        let item = &parsed.items[0];
        assert_eq!(item.identity_kind, NewsItemIdentityKind::PublisherGuid);
        assert_eq!(
            item.canonical_url.as_deref(),
            Some("https://news.example/local/42")
        );
        assert_eq!(item.summary_text, "Court resume");
        assert_eq!(item.body_text, "Texte complet local.");
        assert!(!item.summary_text.contains("alert"));

        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <link rel="alternate" href="/story/9"/>
    <published>2026-12-22T10:00:00Z</published>
    <updated>2026-12-22T11:00:00Z</updated>
    <summary>Short summary</summary>
    <content>Full story content</content>
  </entry>
</feed>"#;
        let atom_parsed = parse_news_feed(atom, Some(&base))?;
        assert_eq!(atom_parsed.items.len(), 1);
        let e = &atom_parsed.items[0];
        assert_eq!(e.identity_kind, NewsItemIdentityKind::DerivedLinkTime);
        assert_eq!(e.summary_text, "Short summary");
        assert_eq!(e.body_text, "Full story content");
        assert_ne!(e.published_ms, e.updated_ms);
        Ok(())
    }

    #[test]
    fn refuses_dtd_and_xinclude_in_news_feeds() {
        let dtd = r#"<?xml version="1.0"?><!DOCTYPE rss><rss version="2.0"><channel/></rss>"#;
        assert!(parse_news_feed(dtd, None).is_err());

        let xinc = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="file:///etc/passwd"/></feed>"#;
        assert!(parse_news_feed(xinc, None).is_err());
    }
}
