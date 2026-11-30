//! The full-text index message search reads: an FTS5 trigram index of the
//! text [`SEARCHED_TEXT`] matches, kept up to date by triggers on `messages`,
//! inside the encrypted archive.
//!
//! The index only narrows a search to candidate rows. The search still
//! matches each candidate with the `LIKE` it always used, so results never
//! change: the trigram tokenizer folds case at least as far as `LIKE` does,
//! so every row `LIKE` matches is a candidate. Trigrams need three
//! characters, so a shorter needle scans as before.
//!
//! Index rows are keyed by `messages.rowid`. Anything that renumbers rowids
//! (`VACUUM`, `sqlcipher_export`) must rebuild the index by changing
//! [`VERSION`].

use rusqlite::{Connection, OptionalExtension, Result, params};

use super::{Batch, SEARCHED_TEXT};

const VERSION: &str = "1";
/// The `meta` key holding `<VERSION>:<progress>`, where the progress is
/// the highest rowid the backfill has indexed, or `done`.
const META: &str = "search_index";
const DONE: &str = "done";

fn schema() -> String {
    let text = SEARCHED_TEXT.replace("content", "NEW.content");
    format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS message_search
             USING fts5(body, content='', contentless_delete=1, tokenize='trigram');
         CREATE TRIGGER IF NOT EXISTS message_search_insert AFTER INSERT ON messages
         WHEN json_valid(NEW.content) BEGIN
             INSERT OR REPLACE INTO message_search (rowid, body) VALUES (NEW.rowid, {text});
         END;
         CREATE TRIGGER IF NOT EXISTS message_search_update AFTER UPDATE OF content ON messages
         WHEN OLD.content IS NOT NEW.content BEGIN
             DELETE FROM message_search WHERE rowid = OLD.rowid;
             INSERT INTO message_search (rowid, body)
                 SELECT NEW.rowid, {text} WHERE json_valid(NEW.content);
         END;
         CREATE TRIGGER IF NOT EXISTS message_search_delete AFTER DELETE ON messages BEGIN
             DELETE FROM message_search WHERE rowid = OLD.rowid;
         END;"
    )
}

fn state(connection: &Connection) -> Result<Option<String>> {
    connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META],
            |row| row.get(0),
        )
        .optional()
}

fn set_state(connection: &Connection, progress: &str) -> Result<()> {
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META, format!("{VERSION}:{progress}")],
    )?;
    Ok(())
}

/// Creates the index and its triggers. An archive that already holds
/// messages is left for [`backfill`] to index over time, so a large one does
/// not hold up startup.
pub(super) fn prepare(connection: &Connection) -> Result<()> {
    let current = state(connection)?
        .is_some_and(|state| state.split_once(':').map(|(version, _)| version) == Some(VERSION));
    if current {
        return connection.execute_batch(&schema());
    }
    let batch = Batch::begin(connection)?;
    batch.execute_batch(
        "DROP TRIGGER IF EXISTS message_search_insert;
         DROP TRIGGER IF EXISTS message_search_update;
         DROP TRIGGER IF EXISTS message_search_delete;
         DROP TABLE IF EXISTS message_search;",
    )?;
    batch.execute_batch(&schema())?;
    let empty = !batch.query_row("SELECT EXISTS (SELECT 1 FROM messages)", [], |row| {
        row.get::<_, bool>(0)
    })?;
    set_state(&batch, if empty { DONE } else { "0" })?;
    batch.commit()
}

/// Records an empty archive's index as complete, after the archive was
/// cleared along with its `meta`.
pub(super) fn mark_complete(connection: &Connection) -> Result<()> {
    set_state(connection, DONE)
}

/// Whether every archived message is in the index, so a search may rely on it.
pub(super) fn ready(connection: &Connection) -> Result<bool> {
    Ok(state(connection)?.is_some_and(|state| state == format!("{VERSION}:{DONE}")))
}

/// Indexes up to `limit` of the messages archived before the index existed,
/// in one transaction, and records how far it got. True once all are.
pub(super) fn backfill(connection: &Connection, limit: usize) -> Result<bool> {
    let Some(state) = state(connection)? else {
        return Ok(true);
    };
    let Some((VERSION, progress)) = state.split_once(':') else {
        return Ok(true);
    };
    if progress == DONE {
        return Ok(true);
    }
    let through: i64 = progress.parse().unwrap_or(0);
    let batch = Batch::begin(connection)?;
    let last: Option<i64> = batch.query_row(
        "SELECT max(rowid) FROM
             (SELECT rowid FROM messages WHERE rowid > ?1 ORDER BY rowid LIMIT ?2)",
        params![through, limit as i64],
        |row| row.get(0),
    )?;
    let done = match last {
        None => {
            set_state(&batch, DONE)?;
            true
        }
        Some(last) => {
            batch.execute(
                &format!(
                    "INSERT OR REPLACE INTO message_search (rowid, body)
                     SELECT rowid, {SEARCHED_TEXT} FROM messages
                     WHERE rowid > ?1 AND rowid <= ?2 AND json_valid(content)"
                ),
                params![through, last],
            )?;
            set_state(&batch, &last.to_string())?;
            false
        }
    };
    batch.commit()?;
    Ok(done)
}

/// The FTS5 phrase that finds `needle` as a substring, when it is long
/// enough to have a trigram. It is lowercased as the `LIKE` pattern is.
pub(super) fn phrase(needle: &str) -> Option<String> {
    let needle = needle.trim().to_lowercase();
    (needle.chars().count() >= 3).then(|| format!("\"{}\"", needle.replace('"', "\"\"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_sqlcipher_has_fts5_with_trigrams_and_contentless_delete() {
        let connection = Connection::open_in_memory().unwrap();
        let version: String = connection
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .unwrap();
        connection
            .execute_batch(
                "CREATE VIRTUAL TABLE probe USING fts5(body, content='', contentless_delete=1, tokenize='trigram');
                 INSERT INTO probe (rowid, body) VALUES (1, 'Café au lait'), (2, 'naïve 🎉 party');
                 INSERT OR REPLACE INTO probe (rowid, body) VALUES (1, 'replaced text');
                 DELETE FROM probe WHERE rowid = 2;
                 INSERT INTO probe (rowid, body) VALUES (3, 'CAFÉ');",
            )
            .unwrap_or_else(|error| panic!("SQLite {version}: {error}"));
        let hits = |query: &str| -> Vec<i64> {
            connection
                .prepare("SELECT rowid FROM probe WHERE probe MATCH ?1 ORDER BY rowid")
                .unwrap()
                .query_map([query], |row| row.get(0))
                .unwrap()
                .collect::<Result<_>>()
                .unwrap()
        };
        assert_eq!(hits("\"café\""), [3], "case folds beyond ASCII");
        assert_eq!(hits("\"replaced\""), [1]);
        assert!(hits("\"au lait\"").is_empty(), "a replaced row is gone");
        assert!(hits("\"party\"").is_empty(), "a deleted row is gone");
    }

    #[test]
    fn the_trigger_text_is_the_searched_text_of_the_new_row() {
        assert_eq!(SEARCHED_TEXT.matches("content").count(), 6);
        assert_eq!(schema().matches("NEW.content, '$.").count(), 12);
    }

    #[test]
    fn short_needles_have_no_phrase_and_quotes_are_escaped() {
        assert_eq!(phrase(" ab "), None);
        assert_eq!(phrase("🎉🎉"), None);
        assert_eq!(phrase("ÉCO"), Some("\"éco\"".into()));
        assert_eq!(phrase("say \"hi\""), Some("\"say \"\"hi\"\"\"".into()));
    }
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    use crate::archive::{Archive, tests::message};
    use crate::model::{Content, PollState};

    const CHAT: &str = "1@s.whatsapp.net";
    const OTHER: &str = "2@s.whatsapp.net";

    fn ids(messages: Vec<crate::model::Message>) -> Vec<String> {
        messages.into_iter().map(|message| message.id).collect()
    }

    /// The ids of the rows the index itself names for `needle`, without the
    /// `LIKE` that would hide a stale entry.
    fn indexed(archive: &Archive, needle: &str) -> Vec<String> {
        archive
            .connection
            .prepare(
                "SELECT messages.id FROM message_search
                 JOIN messages ON messages.rowid = message_search.rowid
                 WHERE message_search MATCH ?1 ORDER BY messages.id",
            )
            .unwrap()
            .query_map([phrase(needle).unwrap()], |row| row.get(0))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    fn entries(archive: &Archive) -> i64 {
        archive
            .connection
            .query_row("SELECT count(*) FROM message_search", [], |row| row.get(0))
            .unwrap()
    }

    fn fixture() -> Archive {
        let archive = Archive::in_memory().unwrap();
        let texts = [
            "Café au lait",
            "CAFÉ CRÈME",
            "café",
            "Cafe sans accent",
            "naïve résumé",
            "🎉 party 🎉",
            "PARTY time",
            "100% sure",
            "under_score here",
            "Straße",
            "İstanbul",
            "say \"hi\" there",
            "multi\nline café",
        ];
        for (index, text) in texts.iter().enumerate() {
            let chat = if index % 2 == 0 { CHAT } else { OTHER };
            let mut row = message(chat, &format!("t{index}"), index as i64, false);
            row.content = Content::text(*text);
            archive.insert_message(&row, None).unwrap();
        }
        let mut contact = message(CHAT, "contact", 50, false);
        contact.content = Content::Contact {
            display_name: "Zoë Contact".into(),
            vcard: "BEGIN:VCARD".into(),
        };
        let mut poll = message(CHAT, "poll", 51, true);
        poll.content = Content::Poll {
            question: "Where for CAFÉ?".into(),
            options: vec!["Here".into()],
            state: PollState::default(),
        };
        let mut place = message(OTHER, "place", 52, false);
        place.content = Content::Location {
            latitude: 0.0,
            longitude: 0.0,
            name: Some("Le Café".into()),
            address: None,
        };
        let mut timer = message(CHAT, "timer", 53, false);
        timer.content = Content::DisappearingTimer { seconds: 60 };
        for row in [&contact, &poll, &place, &timer] {
            archive.insert_message(row, None).unwrap();
        }
        archive
            .insert_message(&message(CHAT, "broken", 99, false), None)
            .unwrap();
        archive.execute_for_tests("UPDATE messages SET content = x'00' WHERE id = 'broken'");
        archive
    }

    #[test]
    fn indexed_searches_find_exactly_what_the_scan_finds() {
        let archive = fixture();
        assert!(ready(&archive.connection).unwrap());
        let needles = [
            "café", "CAFÉ", "Café", "cafe", "caf", "afé", "é a", "CRÈME", "crème", "🎉 p", "🎉 ",
            "party", "PARTY", "100%", "0% s", "r_s", "_sc", "ße", "straße", "STRASSE", "istanbul",
            "İst", "\"hi\"", "y \"", "i\nl", "zoë", "ZOË", "where", "le café", "naïve", "  caf  ",
            "xyz", "ca", "é", "a", "",
        ];
        let mut found = 0;
        for needle in needles {
            let scanned = ids(archive.search_messages_with(needle, 100, None).unwrap());
            let indexed = ids(archive
                .search_messages_with(needle, 100, phrase(needle).as_deref())
                .unwrap());
            assert_eq!(indexed, scanned, "{needle:?}");
            assert_eq!(ids(archive.search_messages(needle, 100).unwrap()), scanned);
            for chat in [CHAT, OTHER] {
                for (from, until) in [(None, None), (Some(2), Some(52))] {
                    let scanned = ids(archive
                        .search_chat_messages_with(chat, needle, from, until, 100, None)
                        .unwrap());
                    let indexed = ids(archive
                        .search_chat_messages_with(
                            chat,
                            needle,
                            from,
                            until,
                            100,
                            phrase(needle).as_deref(),
                        )
                        .unwrap());
                    assert_eq!(indexed, scanned, "{needle:?} in {chat}");
                }
            }
            found += scanned.len();
        }
        assert!(found > 20, "the fixture exercises matches, not only misses");
        assert_eq!(
            ids(archive.search_messages("CAFÉ", 100).unwrap()),
            ["place", "t12", "t2", "t0"],
            "the needle is lowercased, but an uppercase É in the text is not, as with LIKE"
        );
        assert!(
            ids(archive.search_messages("crème", 100).unwrap()).is_empty(),
            "LIKE never folded É, so the index does not either"
        );
    }

    #[test]
    fn the_index_follows_inserts_edits_revokes_and_deletes() {
        let archive = Archive::in_memory().unwrap();
        let mut row = message(CHAT, "m1", 1, false);
        row.content = Content::text("original wording");
        archive.insert_message(&row, None).unwrap();
        assert_eq!(indexed(&archive, "original"), ["m1"]);

        row.content = Content::text("upserted wording");
        archive.insert_message(&row, None).unwrap();
        assert!(indexed(&archive, "original").is_empty());
        assert_eq!(indexed(&archive, "upserted"), ["m1"]);

        archive
            .set_edited_content(CHAT, "m1", &Content::text("edited wording"), &[])
            .unwrap();
        assert!(indexed(&archive, "upserted").is_empty());
        assert_eq!(indexed(&archive, "edited"), ["m1"]);
        assert_eq!(ids(archive.search_messages("edited", 10).unwrap()), ["m1"]);

        archive.mark_revoking(CHAT, "m1").unwrap();
        assert!(indexed(&archive, "wording").is_empty());
        assert!(archive.search_messages("edited", 10).unwrap().is_empty());

        let mut doomed = message(CHAT, "m2", 2, false);
        doomed.content = Content::text("doomed wording");
        archive.insert_message(&doomed, None).unwrap();
        assert_eq!(indexed(&archive, "doomed"), ["m2"]);
        archive.delete_message(CHAT, "m2").unwrap();
        assert!(indexed(&archive, "doomed").is_empty());
        assert_eq!(entries(&archive), 1, "only the revoked row's empty text");

        archive.clear().unwrap();
        assert!(ready(&archive.connection).unwrap());
        assert_eq!(entries(&archive), 0);
    }

    #[test]
    fn an_older_archive_is_indexed_in_chunks_and_resumes_after_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive.db");
        let key = [5; 32];
        let archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
        for index in 0..25 {
            let mut row = message(CHAT, &format!("m{index:02}"), index, false);
            row.content = Content::text(format!("needle number {index}"));
            archive.insert_message(&row, None).unwrap();
        }
        archive.execute_for_tests(
            "DROP TRIGGER message_search_insert;
             DROP TRIGGER message_search_update;
             DROP TRIGGER message_search_delete;
             DROP TABLE message_search;
             DELETE FROM meta WHERE key = 'search_index';",
        );
        drop(archive);

        let archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
        assert!(!ready(&archive.connection).unwrap());
        assert_eq!(
            archive.search_messages("needle", 100).unwrap().len(),
            25,
            "until the index is complete, searches scan"
        );
        assert!(!archive.index_for_search(10).unwrap());
        let mut late = message(CHAT, "late", 100, false);
        late.content = Content::text("needle arriving meanwhile");
        archive.insert_message(&late, None).unwrap();
        drop(archive);

        let archive = Archive::open_encrypted_for_test(&path, &key).unwrap();
        assert_eq!(
            state(&archive.connection).unwrap().as_deref(),
            Some("1:10"),
            "the progress survives a restart"
        );
        let mut chunks = 0;
        while !archive.index_for_search(10).unwrap() {
            chunks += 1;
            assert!(chunks < 10);
        }
        assert_eq!(chunks, 2);
        assert!(ready(&archive.connection).unwrap());
        assert_eq!(indexed(&archive, "needle").len(), 26);
        assert_eq!(archive.search_messages("needle", 100).unwrap().len(), 26);
        assert!(archive.index_for_search(10).unwrap());
    }
}
