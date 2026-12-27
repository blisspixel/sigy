use rusqlite::Connection;

use super::{Store, migrate, revert_068_for_tests};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn schema_v68_rolls_back_partial_upgrade_and_retries() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("catalog.db");
    drop(Store::open(&path)?);
    let db = Connection::open(&path)?;
    revert_068_for_tests(&db)?;
    revert_068_for_tests(&db)?;
    // Force a failure after CREATE TABLE, during trigger creation.
    db.execute_batch(
        "CREATE TRIGGER monitor_news_audio_links_retained
         BEFORE DELETE ON monitor_news_findings BEGIN SELECT 1; END;",
    )?;
    assert!(Store::open(&path).is_err());
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 67);
    let tables: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name = 'monitor_news_audio_links'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(tables, 0);
    db.execute_batch(
        "DROP TRIGGER monitor_news_audio_links_retained;
         PRAGMA foreign_keys = OFF;
         CREATE TABLE broken_reference(monitor_id TEXT REFERENCES monitors(id));
         INSERT INTO broken_reference VALUES ('missing');",
    )?;
    assert!(matches!(
        Store::open(&path),
        Err(crate::Error::CatalogIntegrity)
    ));
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 67);
    db.execute_batch("DROP TABLE broken_reference;")?;
    drop(Store::open(&path)?);
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, super::SCHEMA_VERSION);
    let rows: i64 = db.query_row("SELECT count(*) FROM monitor_news_audio_links", [], |row| {
        row.get(0)
    })?;
    assert_eq!(rows, 0);
    Ok(())
}

#[test]
fn schema_v68_enforces_same_monitor_and_retains_the_original_link() -> TestResult {
    // Keep the three parent keys independent of the service's insertion checks.
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA recursive_triggers = OFF;
         CREATE TABLE monitor_news_findings(monitor_id, id, PRIMARY KEY(monitor_id, id));
         CREATE TABLE monitor_findings(monitor_id, id, PRIMARY KEY(monitor_id, id));
         CREATE TABLE monitor_versions(monitor_id, version, PRIMARY KEY(monitor_id, version));
         INSERT INTO monitor_news_findings VALUES ('a','news'), ('b','other-news');
         INSERT INTO monitor_findings VALUES ('a','audio'), ('a','second'), ('b','other-audio');
         INSERT INTO monitor_versions VALUES ('a',1), ('b',2);
         PRAGMA user_version = 67;",
    )?;
    let transaction = db.transaction()?;
    migrate(&transaction, 67)?;
    transaction.commit()?;
    let insert = "INSERT INTO monitor_news_audio_links
                  (monitor_id, news_finding_id, audio_finding_id, monitor_version)
                  VALUES ('a', ?1, ?2, ?3)";
    for row in [
        ("other-news", "audio", 1),
        ("news", "other-audio", 1),
        ("news", "audio", 2),
    ] {
        let err = db.execute(insert, row);
        assert!(
            matches!(err, Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation))
        );
    }
    db.execute(insert, ("news", "audio", 1))?;
    for statement in [
        "UPDATE monitor_news_audio_links SET audio_finding_id = 'second'",
        "DELETE FROM monitor_news_audio_links",
        "INSERT OR REPLACE INTO monitor_news_audio_links VALUES ('a','news','second',1)",
    ] {
        let err = db.execute(statement, []);
        assert!(
            matches!(err, Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation))
        );
    }
    let retained: String = db.query_row(
        "SELECT audio_finding_id FROM monitor_news_audio_links WHERE monitor_id = 'a'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(retained, "audio");
    Ok(())
}
