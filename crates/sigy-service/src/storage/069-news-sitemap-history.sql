-- Per-URL sitemap lastmod history for incremental news scrape refreshes (#13).
CREATE TABLE news_sitemap_urls (
    source_id TEXT NOT NULL REFERENCES news_sources(id),
    url TEXT NOT NULL CHECK(length(url) BETWEEN 1 AND 2048),
    lastmod_ms INTEGER NOT NULL,
    fetched_ms INTEGER NOT NULL CHECK(fetched_ms >= 0),
    PRIMARY KEY (source_id, url)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_news_sitemap_urls_source_fetched
    ON news_sitemap_urls(source_id, fetched_ms DESC, url ASC);

PRAGMA user_version = 69;
