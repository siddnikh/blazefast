//! Which chats an AI agent connected over MCP may read, and in which it may
//! send without asking each time.
//!
//! Only the worker writes this table, and only for a command the window
//! sends after the owner chose so in the window or the menu-bar item. The
//! MCP server reads it through a read-only connection.

use super::{Archive, BARE_COLUMNS, Result, params, search_pattern, searched_message};
use crate::model::Message;
use rusqlite::OptionalExtension;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_access (
    chat TEXT PRIMARY KEY,
    read INTEGER NOT NULL DEFAULT 0,
    auto_send INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS agent_transcripts (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    model TEXT NOT NULL,
    language TEXT,
    text TEXT NOT NULL,
    made_at INTEGER NOT NULL,
    PRIMARY KEY (chat, id)
);
CREATE TRIGGER IF NOT EXISTS delete_agent_transcripts AFTER DELETE ON messages BEGIN
    DELETE FROM agent_transcripts WHERE chat = old.chat AND id = old.id;
END;
";

/// A voice note's or audio's words, as a local model heard them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTranscript {
    pub text: String,
    pub language: Option<String>,
    /// The model file's name.
    pub model: String,
}

/// Chats an agent may read: approved, and not locked on the phone.
const READABLE: &str = "SELECT a.chat FROM agent_access a JOIN chats c ON c.id = a.chat
    WHERE a.read = 1 AND c.locked = 0";

/// Messages that are no conversation: call entries and timer notices.
const NOT_LOCAL: &str = "id NOT LIKE 'zapfast-call-%' AND id NOT LIKE 'zapfast-timer-%'";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentAccess {
    pub read: bool,
    /// Replies go out without asking. Never without `read`.
    pub auto_send: bool,
}

impl AgentAccess {
    pub fn normalized(self) -> Self {
        Self {
            read: self.read,
            auto_send: self.read && self.auto_send,
        }
    }

    /// Whether `self` grants nothing that `other` does not.
    pub fn within(self, other: Self) -> bool {
        (!self.read || other.read) && (!self.auto_send || other.auto_send)
    }

    /// What both allow.
    pub fn meet(self, other: Self) -> Self {
        Self {
            read: self.read && other.read,
            auto_send: self.auto_send && other.auto_send,
        }
    }
}

impl Archive {
    /// A read-only connection with a fixture key, as `export_reader` opens
    /// one with the keyring's.
    #[cfg(test)]
    pub(crate) fn reader_for_test(path: &std::path::Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        Ok(Self {
            connection: super::encryption::read_only(path, key)?,
        })
    }

    pub fn agent_access(&self, chat: &str) -> Result<AgentAccess> {
        Ok(self
            .connection
            .query_row(
                "SELECT read, auto_send FROM agent_access WHERE chat = ?1",
                params![chat],
                |row| {
                    Ok(AgentAccess {
                        read: row.get(0)?,
                        auto_send: row.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default()
            .normalized())
    }

    /// Every chat an agent may read, with its permissions, by chat id.
    pub fn agent_accesses(&self) -> Result<Vec<(String, AgentAccess)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, read, auto_send FROM agent_access WHERE read = 1 ORDER BY chat",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                AgentAccess {
                    read: row.get(1)?,
                    auto_send: row.get(2)?,
                }
                .normalized(),
            ))
        })?;
        rows.collect()
    }

    /// Stores what an agent may do in `chat`. Taking read access away takes
    /// the row away, sending without asking included.
    pub fn set_agent_access(&self, chat: &str, access: AgentAccess, at: i64) -> Result<()> {
        let access = access.normalized();
        if !access.read {
            self.connection
                .execute("DELETE FROM agent_access WHERE chat = ?1", params![chat])?;
            return Ok(());
        }
        self.connection.execute(
            "INSERT INTO agent_access (chat, read, auto_send, updated_at) VALUES (?1, 1, ?2, ?3)
             ON CONFLICT(chat) DO UPDATE SET read = 1, auto_send = excluded.auto_send,
                updated_at = excluded.updated_at",
            params![chat, access.auto_send, at],
        )?;
        Ok(())
    }

    /// Moves a privacy id's permissions onto its phone-number chat, keeping
    /// whatever either allowed: the owner approved the person, under
    /// whichever id the chat was filed then.
    pub(super) fn merge_agent_access(
        connection: &rusqlite::Connection,
        from: &str,
        to: &str,
    ) -> Result<()> {
        connection.execute(
            "INSERT INTO agent_access (chat, read, auto_send, updated_at)
             SELECT ?2, read, auto_send, updated_at FROM agent_access WHERE chat = ?1
             ON CONFLICT(chat) DO UPDATE SET
                read = MAX(read, excluded.read),
                auto_send = MAX(auto_send, excluded.auto_send),
                updated_at = MAX(updated_at, excluded.updated_at)",
            params![from, to],
        )?;
        connection.execute("DELETE FROM agent_access WHERE chat = ?1", params![from])?;
        connection.execute(
            "UPDATE OR IGNORE agent_transcripts SET chat = ?2 WHERE chat = ?1",
            params![from, to],
        )?;
        connection.execute(
            "DELETE FROM agent_transcripts WHERE chat = ?1",
            params![from],
        )?;
        Ok(())
    }

    /// The transcript kept for a message that is still in the archive.
    pub fn agent_transcript(&self, chat: &str, id: &str) -> Result<Option<AgentTranscript>> {
        self.connection
            .query_row(
                "SELECT t.text, t.language, t.model FROM agent_transcripts t
                 JOIN messages m ON m.chat = t.chat AND m.id = t.id
                 WHERE t.chat = ?1 AND t.id = ?2",
                params![chat, id],
                |row| {
                    Ok(AgentTranscript {
                        text: row.get(0)?,
                        language: row.get(1)?,
                        model: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    /// Keeps a transcript for a message in the archive. Returns whether the
    /// message was there to keep it for.
    pub fn put_agent_transcript(
        &self,
        chat: &str,
        id: &str,
        transcript: &AgentTranscript,
        at: i64,
    ) -> Result<bool> {
        Ok(self.connection.execute(
            "INSERT INTO agent_transcripts (chat, id, model, language, text, made_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS
                (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)
             ON CONFLICT(chat, id) DO UPDATE SET model = excluded.model,
                language = excluded.language, text = excluded.text,
                made_at = excluded.made_at",
            params![
                chat,
                id,
                transcript.model,
                transcript.language,
                transcript.text,
                at
            ],
        )? > 0)
    }

    /// The newest message row, the start of a cursor that waits for more.
    pub fn agent_cursor(&self) -> Result<i64> {
        self.connection
            .query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages", [], |row| {
                row.get(0)
            })
    }

    /// Incoming messages filed after the row `after` up to the row `upto`,
    /// sent at `since` or later, in readable chats, oldest filed first, each
    /// with its row.
    ///
    /// Rows count, not events: messages filed during a sync or a privacy
    /// recovery raise no event but are found here all the same.
    pub fn agent_new_messages(
        &self,
        after: i64,
        upto: i64,
        since: i64,
        limit: usize,
    ) -> Result<Vec<(i64, Message)>> {
        let sql = format!(
            "SELECT {BARE_COLUMNS}, rowid FROM messages
             WHERE rowid > ?1 AND rowid <= ?2 AND from_me = 0 AND timestamp >= ?3
               AND {NOT_LOCAL} AND chat IN ({READABLE})
             ORDER BY rowid LIMIT ?4"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params![after, upto, since, limit as i64], |row| {
            Ok((row.get(17)?, searched_message(row)?))
        })?;
        rows.collect()
    }

    /// Chats outside agent access that were sent something filed after the
    /// row `after` up to `upto`, sent at `since` or later. Locked chats are
    /// never named.
    pub fn agent_new_elsewhere(&self, after: i64, upto: i64, since: i64) -> Result<Vec<String>> {
        let sql = format!(
            "SELECT DISTINCT m.chat FROM messages m JOIN chats c ON c.id = m.chat AND c.locked = 0
             WHERE m.rowid > ?1 AND m.rowid <= ?2 AND m.from_me = 0 AND m.timestamp >= ?3
               AND m.id NOT LIKE 'zapfast-call-%' AND m.id NOT LIKE 'zapfast-timer-%'
               AND m.chat NOT IN ({READABLE})
             ORDER BY m.chat"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params![after, upto, since], |row| row.get(0))?;
        rows.collect()
    }

    /// A readable chat's unread incoming messages, the newest `limit` of
    /// them, oldest first: the rows `unread_incoming` would mark read.
    pub fn agent_unread(&self, chat: &str, limit: usize) -> Result<Vec<Message>> {
        let sql = format!(
            "SELECT {BARE_COLUMNS} FROM messages
             WHERE chat = ?1 AND from_me = 0 AND {NOT_LOCAL}
               AND chat IN ({READABLE})
               AND timestamp >= COALESCE((SELECT read_through FROM chats WHERE id = ?1), -1)
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?2"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(params![chat, limit as i64], searched_message)?;
        let mut messages = rows.collect::<Result<Vec<_>>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// Searches readable chats, or the one `chat` when it is readable,
    /// newest first.
    pub fn agent_search(
        &self,
        needle: &str,
        chat: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let Some(pattern) = search_pattern(needle) else {
            return Ok(Vec::new());
        };
        let phrase = self.indexed_phrase(needle)?;
        let candidates = if phrase.is_some() {
            "AND rowid IN (SELECT rowid FROM message_search WHERE message_search MATCH ?4)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT {BARE_COLUMNS} FROM messages
             WHERE chat IN ({READABLE}) AND (?2 IS NULL OR chat = ?2) AND {NOT_LOCAL}
               AND json_valid(content) AND {} LIKE ?1 ESCAPE '\\'
               {candidates}
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?3",
            super::SEARCHED_TEXT
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = match phrase {
            Some(phrase) => statement.query_map(
                params![pattern, chat, limit as i64, phrase],
                searched_message,
            )?,
            None => statement.query_map(params![pattern, chat, limit as i64], searched_message)?,
        };
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Content, Delivery};

    pub(crate) fn message(chat: &str, id: &str, timestamp: i64, text: &str) -> Message {
        Message {
            id: id.to_owned(),
            chat: chat.to_owned(),
            sender: chat.to_owned(),
            sender_name: None,
            from_me: false,
            timestamp,
            content: Content::text(text.to_owned()),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    const READ: AgentAccess = AgentAccess {
        read: true,
        auto_send: false,
    };
    const AUTO: AgentAccess = AgentAccess {
        read: true,
        auto_send: true,
    };

    #[test]
    fn permissions_round_trip_and_sending_never_outlives_reading() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        assert_eq!(archive.agent_access(chat).unwrap(), AgentAccess::default());
        archive.set_agent_access(chat, AUTO, 5).unwrap();
        assert_eq!(archive.agent_access(chat).unwrap(), AUTO);
        archive
            .set_agent_access(
                chat,
                AgentAccess {
                    read: false,
                    auto_send: true,
                },
                6,
            )
            .unwrap();
        assert_eq!(archive.agent_access(chat).unwrap(), AgentAccess::default());
        assert!(archive.agent_accesses().unwrap().is_empty());
    }

    #[test]
    fn permissions_follow_a_privacy_id_onto_its_phone_number() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("77@lid", "Ana").unwrap();
        archive.ensure_chat("5511@s.whatsapp.net", "Ana").unwrap();
        archive.set_agent_access("77@lid", AUTO, 3).unwrap();
        archive.put_lid("77", "5511").unwrap();
        assert_eq!(
            archive.agent_accesses().unwrap(),
            vec![("5511@s.whatsapp.net".to_owned(), AUTO)]
        );

        // Either side's permission survives: the union, never the loss.
        archive.ensure_chat("88@lid", "Bo").unwrap();
        archive.ensure_chat("5522@s.whatsapp.net", "Bo").unwrap();
        archive.set_agent_access("88@lid", READ, 3).unwrap();
        archive
            .set_agent_access("5522@s.whatsapp.net", AUTO, 1)
            .unwrap();
        archive.put_lid("88", "5522").unwrap();
        assert_eq!(archive.agent_access("5522@s.whatsapp.net").unwrap(), AUTO);
        assert_eq!(
            archive.agent_access("88@lid").unwrap(),
            AgentAccess::default()
        );
    }

    #[test]
    fn unlinking_forgets_every_permission() {
        let archive = Archive::in_memory().unwrap();
        archive
            .set_agent_access("1@s.whatsapp.net", READ, 1)
            .unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "ptt", 1, ""), None)
            .unwrap();
        let heard = AgentTranscript {
            text: "hello".into(),
            language: None,
            model: "m".into(),
        };
        archive
            .put_agent_transcript("1@s.whatsapp.net", "ptt", &heard, 1)
            .unwrap();
        archive.clear().unwrap();
        assert!(archive.agent_accesses().unwrap().is_empty());
        let left: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM agent_transcripts", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn agent_search_goes_through_the_index_and_without_it() {
        let archive = Archive::in_memory().unwrap();
        let open = "1@s.whatsapp.net";
        let other = "2@s.whatsapp.net";
        for chat in [open, other] {
            archive.ensure_chat(chat, "Name").unwrap();
        }
        archive.set_agent_access(open, READ, 1).unwrap();
        for (chat, id) in [(open, "a"), (other, "b")] {
            archive
                .insert_message(&message(chat, id, 100, "Needle ok"), None)
                .unwrap();
        }
        assert!(archive.indexed_phrase("needle").unwrap().is_some());
        let found = archive.agent_search("needle", None, 10).unwrap();
        assert_eq!(
            found.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
        assert!(archive.indexed_phrase("ok").unwrap().is_none());
        let short = archive.agent_search("ok", Some(open), 10).unwrap();
        assert_eq!(
            short.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn agent_reads_see_only_approved_unlocked_chats() {
        let archive = Archive::in_memory().unwrap();
        let open = "1@s.whatsapp.net";
        let other = "2@s.whatsapp.net";
        let locked = "3@s.whatsapp.net";
        for chat in [open, other, locked] {
            archive.ensure_chat(chat, "Name").unwrap();
        }
        archive.set_agent_access(open, READ, 1).unwrap();
        archive.set_agent_access(locked, READ, 1).unwrap();
        archive.set_locked(locked, true).unwrap();
        let start = archive.agent_cursor().unwrap();
        for (chat, id) in [(open, "a"), (other, "b"), (locked, "c")] {
            archive
                .insert_message(&message(chat, id, 100, "needle here"), None)
                .unwrap();
        }
        let end = archive.agent_cursor().unwrap();
        let found: Vec<_> = archive
            .agent_new_messages(start, end, 0, 50)
            .unwrap()
            .into_iter()
            .map(|(_, message)| message.id)
            .collect();
        assert_eq!(found, ["a"]);
        assert_eq!(
            archive.agent_new_elsewhere(start, end, 0).unwrap(),
            [other.to_owned()]
        );
        let hits: Vec<_> = archive
            .agent_search("needle", None, 10)
            .unwrap()
            .into_iter()
            .map(|message| message.id)
            .collect();
        assert_eq!(hits, ["a"]);
        assert!(
            archive
                .agent_search("needle", Some(other), 10)
                .unwrap()
                .is_empty()
        );
        assert!(archive.agent_unread(locked, 10).unwrap().is_empty());
        assert_eq!(archive.agent_unread(open, 10).unwrap().len(), 1);
        // Sent long before the cursor's day: history filling in, not news.
        archive
            .insert_message(&message(open, "old", 5, "old"), None)
            .unwrap();
        let end = archive.agent_cursor().unwrap();
        assert!(
            archive
                .agent_new_messages(end - 1, end, 50, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_transcript_is_kept_once_per_message_and_goes_with_it() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ana").unwrap();
        let heard = AgentTranscript {
            text: "see you at five".into(),
            language: Some("en".into()),
            model: "ggml-small-q5_1.bin".into(),
        };
        assert!(
            !archive
                .put_agent_transcript(chat, "gone", &heard, 1)
                .unwrap()
        );
        assert_eq!(archive.agent_transcript(chat, "gone").unwrap(), None);
        archive
            .insert_message(&message(chat, "ptt", 1, ""), None)
            .unwrap();
        assert!(
            archive
                .put_agent_transcript(chat, "ptt", &heard, 1)
                .unwrap()
        );
        assert_eq!(archive.agent_transcript(chat, "ptt").unwrap(), Some(heard));
        archive.delete_message(chat, "ptt").unwrap();
        assert_eq!(archive.agent_transcript(chat, "ptt").unwrap(), None);
        let left: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM agent_transcripts", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(left, 0);
    }
}
