-- Existing news findings have no verified audio or monitor revision to backfill.
CREATE TABLE monitor_news_audio_links (
    monitor_id TEXT NOT NULL,
    news_finding_id TEXT NOT NULL,
    audio_finding_id TEXT NOT NULL,
    monitor_version INTEGER NOT NULL,
    PRIMARY KEY (monitor_id, news_finding_id),
    FOREIGN KEY (monitor_id, news_finding_id) REFERENCES monitor_news_findings(monitor_id, id),
    FOREIGN KEY (monitor_id, audio_finding_id) REFERENCES monitor_findings(monitor_id, id),
    FOREIGN KEY (monitor_id, monitor_version) REFERENCES monitor_versions(monitor_id, version)
) STRICT, WITHOUT ROWID;

-- REPLACE can skip delete triggers when recursive triggers are disabled.
CREATE TRIGGER monitor_news_audio_links_no_replace
BEFORE INSERT ON monitor_news_audio_links
WHEN EXISTS (
    SELECT 1 FROM monitor_news_audio_links
    WHERE monitor_id = NEW.monitor_id AND news_finding_id = NEW.news_finding_id
)
BEGIN
    SELECT RAISE(ABORT, 'news audio link already exists');
END;

CREATE TRIGGER monitor_news_audio_links_no_update
BEFORE UPDATE ON monitor_news_audio_links
BEGIN
    SELECT RAISE(ABORT, 'news audio link is immutable');
END;

CREATE TRIGGER monitor_news_audio_links_retained
BEFORE DELETE ON monitor_news_audio_links
BEGIN
    SELECT RAISE(ABORT, 'news audio link is retained');
END;

PRAGMA user_version = 68;
