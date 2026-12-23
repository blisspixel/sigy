//! RFC 9309 `robots.txt` parsing, `Crawl-delay`, `Sitemap:` discovery, and `noindex`/`noarchive` checks (#13).

use crate::podcast::normalize_http_url;

const MAX_ROBOTS_BYTES: usize = 512 * 1024;
const MAX_RULES: usize = 1_024;
const MAX_SITEMAPS: usize = 16;
const MAX_CRAWL_DELAY_SECS: u64 = 3_600;

/// Single path prefix rule (`Allow` or `Disallow`) parsed from `robots.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RobotsRule {
    pub allow: bool,
    pub path: String,
}

/// Effective RFC 9309 crawl policy evaluated for Sigy before any scrape request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsPolicy {
    AllowAll {
        sitemaps: Vec<String>,
    },
    DisallowAll {
        sitemaps: Vec<String>,
    },
    Rules {
        rules: Vec<RobotsRule>,
        crawl_delay_secs: Option<u64>,
        sitemaps: Vec<String>,
    },
}

impl RobotsPolicy {
    /// Construct crawl policy from HTTP status + optional `robots.txt` body (`RFC 9309` section 2.3).
    ///
    /// - `200..=299`: parse rules matching `sigy` (preferred) else `*`, `Crawl-delay`, and `Sitemap:`.
    /// - `400..=499` excluding `429`: allow all.
    /// - `429`, `500..=599`, or unreachable (`status == None`): disallow all (fail closed).
    #[must_use]
    pub fn from_http_response(status: Option<u16>, body: Option<&str>) -> Self {
        let Some(code) = status else {
            return Self::DisallowAll {
                sitemaps: Vec::new(),
            };
        };
        if (400..=499).contains(&code) && code != 429 {
            return Self::AllowAll {
                sitemaps: Vec::new(),
            };
        }
        if !(200..=299).contains(&code) {
            return Self::DisallowAll {
                sitemaps: Vec::new(),
            };
        }
        parse_robots_body(body.unwrap_or_default())
    }

    /// Evaluate RFC 9309 longest-match-wins access decision (`Allow` wins equal-length ties).
    #[must_use]
    pub fn is_allowed(&self, path_and_query: &str) -> bool {
        let target = if path_and_query.is_empty() {
            "/"
        } else {
            path_and_query
        };
        match self {
            Self::AllowAll { .. } => true,
            Self::DisallowAll { .. } => false,
            Self::Rules { rules, .. } => {
                let mut best: Option<(usize, bool)> = None;
                for rule in rules {
                    if rule_matches(&rule.path, target) {
                        let len = rule.path.len();
                        best = match best {
                            None => Some((len, rule.allow)),
                            Some((prev_len, _)) if len > prev_len => Some((len, rule.allow)),
                            Some((prev_len, prev_allow)) if len == prev_len => {
                                Some((len, prev_allow || rule.allow))
                            }
                            other => other,
                        };
                    }
                }
                best.is_none_or(|(_, allow)| allow)
            }
        }
    }

    /// Effective `Crawl-delay` in milliseconds when declared by the matching agent group.
    #[must_use]
    pub fn crawl_delay_ms(&self) -> Option<u64> {
        match self {
            Self::Rules {
                crawl_delay_secs: Some(secs),
                ..
            } => Some(secs.saturating_mul(1_000)),
            _ => None,
        }
    }

    /// Sitemap URLs extracted from `Sitemap:` lines cleanly bounded by `MAX_SITEMAPS`.
    #[must_use]
    pub fn sitemaps(&self) -> &[String] {
        match self {
            Self::AllowAll { sitemaps }
            | Self::DisallowAll { sitemaps }
            | Self::Rules { sitemaps, .. } => sitemaps,
        }
    }
}

/// Whether response `X-Robots-Tag` or HTML `<meta name="robots">` forbids archiving/indexing.
#[must_use]
pub fn robots_forbids_storage(x_robots_tag: Option<&str>, meta_robots: Option<&str>) -> bool {
    has_forbidden_directive(x_robots_tag) || has_forbidden_directive(meta_robots)
}

fn has_forbidden_directive(raw: Option<&str>) -> bool {
    let Some(text) = raw else {
        return false;
    };
    text.split(|ch: char| ch == ',' || ch.is_whitespace() || ch == ';')
        .map(|tok| tok.trim().to_ascii_lowercase())
        .any(|tok| matches!(tok.as_str(), "noindex" | "noarchive" | "none"))
}

#[derive(Default)]
struct GroupRules {
    rules: Vec<RobotsRule>,
    crawl_delay_secs: Option<u64>,
}

fn apply_path_directive(
    key: &str,
    val: &str,
    active_sigy: bool,
    active_star: bool,
    sigy_group: &mut GroupRules,
    star_group: &mut GroupRules,
) {
    let rule = if val.is_empty() {
        if key != "disallow" {
            return;
        }
        RobotsRule {
            allow: true,
            path: "/".to_owned(),
        }
    } else {
        RobotsRule {
            allow: key == "allow",
            path: val.to_owned(),
        }
    };
    push_rule(active_sigy, sigy_group, rule.clone());
    push_rule(active_star, star_group, rule);
}

fn parse_robots_body(raw: &str) -> RobotsPolicy {
    let body = if raw.len() > MAX_ROBOTS_BYTES {
        &raw[..raw.floor_char_boundary(MAX_ROBOTS_BYTES)]
    } else {
        raw
    };
    let mut sitemaps = Vec::new();
    let mut sigy_group = GroupRules::default();
    let mut star_group = GroupRules::default();
    let mut active_sigy = false;
    let mut active_star = false;
    let mut saw_directive_after_ua = false;

    for raw_line in body.lines() {
        let line = raw_line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            active_sigy = false;
            active_star = false;
            saw_directive_after_ua = false;
            continue;
        }
        let Some((key_raw, val_raw)) = line.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().to_ascii_lowercase();
        let val = val_raw.trim();
        match key.as_str() {
            "sitemap" => {
                if sitemaps.len() < MAX_SITEMAPS
                    && let Some(clean) = normalize_http_url(val)
                    && !sitemaps.contains(&clean)
                {
                    sitemaps.push(clean);
                }
            }
            "user-agent" => {
                if saw_directive_after_ua {
                    active_sigy = false;
                    active_star = false;
                    saw_directive_after_ua = false;
                }
                let token = val.to_ascii_lowercase();
                if token == "sigy" || token.starts_with("sigy/") {
                    active_sigy = true;
                } else if token == "*" {
                    active_star = true;
                }
            }
            "allow" | "disallow" => {
                saw_directive_after_ua = true;
                apply_path_directive(
                    &key,
                    val,
                    active_sigy,
                    active_star,
                    &mut sigy_group,
                    &mut star_group,
                );
            }
            "crawl-delay" => {
                saw_directive_after_ua = true;
                if let Ok(secs) = val.parse::<u64>() {
                    let capped = secs.min(MAX_CRAWL_DELAY_SECS);
                    if active_sigy {
                        sigy_group.crawl_delay_secs = Some(capped);
                    }
                    if active_star {
                        star_group.crawl_delay_secs = Some(capped);
                    }
                }
            }
            _ => {}
        }
    }

    let chosen = if !sigy_group.rules.is_empty() || sigy_group.crawl_delay_secs.is_some() {
        sigy_group
    } else {
        star_group
    };
    RobotsPolicy::Rules {
        rules: chosen.rules,
        crawl_delay_secs: chosen.crawl_delay_secs,
        sitemaps,
    }
}

fn push_rule(active: bool, group: &mut GroupRules, rule: RobotsRule) {
    if active && group.rules.len() < MAX_RULES {
        group.rules.push(rule);
    }
}

fn rule_matches(pattern: &str, target: &str) -> bool {
    if pattern == "/" {
        return target.starts_with('/');
    }
    if let Some(exact) = pattern.strip_suffix('$') {
        wildcard_match(exact, target, true)
    } else {
        wildcard_match(pattern, target, false)
    }
}

fn wildcard_match(pattern: &str, target: &str, exact_end: bool) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return if exact_end {
            target == parts[0]
        } else {
            target.starts_with(parts[0])
        };
    }
    let Some(first) = parts.first() else {
        return false;
    };
    if !target.starts_with(first) {
        return false;
    }
    let mut cursor = first.len();
    for segment in &parts[1..parts.len().saturating_sub(1)] {
        if segment.is_empty() {
            continue;
        }
        let Some(pos) = target[cursor..].find(segment) else {
            return false;
        };
        cursor += pos + segment.len();
    }
    let Some(last) = parts.last() else {
        return false;
    };
    if last.is_empty() {
        return true;
    }
    if exact_end {
        target[cursor..].ends_with(last)
    } else {
        target[cursor..].contains(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_rfc9309_status_and_agent_specificity() {
        assert!(RobotsPolicy::from_http_response(Some(404), None).is_allowed("/local/1"));
        assert!(!RobotsPolicy::from_http_response(Some(503), None).is_allowed("/local/1"));
        assert!(!RobotsPolicy::from_http_response(None, None).is_allowed("/local/1"));

        let body = "\
User-agent: *
Disallow: /private/
Crawl-delay: 10
Sitemap: https://outlet.example/news-sitemap.xml

User-agent: sigy
Disallow: /private/drafts
Allow: /private/public
Crawl-delay: 7
";
        let policy = RobotsPolicy::from_http_response(Some(200), Some(body));
        assert!(policy.is_allowed("/private/public/article"));
        assert!(!policy.is_allowed("/private/drafts/a"));
        assert_eq!(policy.crawl_delay_ms(), Some(7_000));
        assert_eq!(
            policy.sitemaps(),
            &["https://outlet.example/news-sitemap.xml".to_owned()]
        );

        assert!(robots_forbids_storage(Some("noindex, follow"), None));
        assert!(robots_forbids_storage(None, Some("noarchive")));
        assert!(!robots_forbids_storage(Some("index, follow"), None));
    }

    #[test]
    fn robots_429_fails_closed_and_multibyte_truncation_never_panics() {
        assert!(!RobotsPolicy::from_http_response(Some(429), None).is_allowed("/articles/1"));
        let prefix = "User-agent: *\nDisallow: /secret/\n# ";
        let mut raw = prefix.to_owned();
        while raw.len() <= MAX_ROBOTS_BYTES + 16 {
            raw.push('\u{FFFD}');
        }
        let policy = RobotsPolicy::from_http_response(Some(200), Some(&raw));
        assert!(!policy.is_allowed("/secret/1"));
        assert!(policy.is_allowed("/public/1"));
    }
}
