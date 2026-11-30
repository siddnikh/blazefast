//! The worker's side of AI agent access: the permissions table it alone
//! writes, and the last check before an agent's reply goes out.

use std::collections::HashMap;

use super::{Event, Worker};
use crate::archive::AgentAccess;
use crate::mcp::{AgentApproval, AgentRefusal, DownloadReply, DownloadResult};
use crate::model::ChatId;

/// An attachment: its chat, its message, and a carousel card's index.
type AttachmentKey = (ChatId, String, Option<usize>);

/// What the window was last told, so it hears only of changes.
#[derive(Default)]
pub(super) struct AgentState {
    ready_sent: Option<bool>,
    access_sent: Option<Vec<(ChatId, AgentAccess)>>,
    /// Agents waiting for attachments, answered when each download settles,
    /// whoever started it.
    downloads: HashMap<AttachmentKey, Vec<DownloadReply>>,
}

impl Worker {
    /// Tells the window whether locked chats are known yet. It runs on every
    /// turn of the loop, so it follows every way that changes.
    pub(super) fn sync_agent_state(&mut self) {
        if self.agent.ready_sent != Some(self.privacy_ready) {
            self.agent.ready_sent = Some(self.privacy_ready);
            self.emit(Event::AgentReady(self.privacy_ready));
        }
        if self.agent.access_sent.is_none() {
            self.refresh_agent_access();
        }
    }

    /// Sends the permissions again when the table changed, which a privacy
    /// id merging into a phone number or an unlink can do too.
    pub(super) fn refresh_agent_access(&mut self) {
        let access = match self.archive.agent_accesses() {
            Ok(access) => access,
            Err(error) => {
                log::warn!("could not read agent permissions: {error}");
                return;
            }
        };
        if self.agent.access_sent.as_ref() != Some(&access) {
            self.agent.access_sent = Some(access.clone());
            self.emit(Event::AgentAccess(access));
        }
    }

    pub(super) fn set_agent_access(&mut self, chat: ChatId, access: AgentAccess) {
        let chat = self.canonical_str(&chat);
        if let Err(error) = self
            .archive
            .set_agent_access(&chat, access, crate::util::now())
        {
            log::warn!("could not save an agent permission: {error}");
        }
        // Always answered, changed or not: the window holds the owner's
        // choice over what it has heard until this arrives.
        self.agent.access_sent = None;
        self.refresh_agent_access();
    }

    /// Sends an agent's reply after checking, from this account's own
    /// archive, everything the window checked when it asked.
    pub(super) fn agent_send_text(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        approval: AgentApproval,
    ) -> Result<String, AgentRefusal> {
        if !self.privacy_ready {
            return Err(AgentRefusal::NotReady);
        }
        let chat = self.canonical_str(&chat);
        let row = match self.archive.chat(&chat) {
            Ok(Some(row)) => row,
            Ok(None) => return Err(AgentRefusal::UnknownChat),
            Err(_) => return Err(AgentRefusal::Unavailable),
        };
        if row.locked {
            return Err(AgentRefusal::Locked);
        }
        if self.blocklist.contains(&chat) {
            return Err(AgentRefusal::Blocked);
        }
        if !self.destination_writable(&chat) {
            return Err(AgentRefusal::ReadOnly);
        }
        let access = self
            .archive
            .agent_access(&chat)
            .map_err(|_| AgentRefusal::Unavailable)?;
        if !access.read {
            return Err(AgentRefusal::NotApproved);
        }
        if approval == AgentApproval::AutoSend && !access.auto_send {
            return Err(AgentRefusal::AutoSendOff);
        }
        if crate::mcp::text::mentions_everyone(&text) {
            return Err(AgentRefusal::MentionsEveryone);
        }
        if let Some(reason) = crate::mcp::text::refusal(&text) {
            return Err(AgentRefusal::UnsafeText(reason));
        }
        // Only a message of this same chat is quoted.
        let quoting = quoting.map(crate::model::ReplyTarget::from);
        self.dispatch_text(&chat, text, quoting.as_ref(), &[], None)
            .map_err(AgentRefusal::from)
    }
}

impl Worker {
    /// Fetches one attachment for an agent after checking, from this
    /// account's own archive, that the chat is ready, unlocked and readable.
    pub(super) fn agent_download(
        &mut self,
        chat: ChatId,
        message: String,
        card: Option<usize>,
        reply: DownloadReply,
    ) {
        let chat = self.canonical_str(&chat);
        let refusal = |reason: &str| Err::<std::path::PathBuf, _>(reason.to_owned());
        if !self.privacy_ready {
            let _ = reply.send(refusal(&AgentRefusal::NotReady.to_string()));
            return;
        }
        match self.archive.chat(&chat) {
            Ok(Some(row)) if !row.locked => {}
            Ok(_) => {
                let _ = reply.send(refusal("no such chat"));
                return;
            }
            Err(_) => {
                let _ = reply.send(refusal(&AgentRefusal::Unavailable.to_string()));
                return;
            }
        }
        if !self
            .archive
            .agent_access(&chat)
            .is_ok_and(|access| access.read)
        {
            let _ = reply.send(refusal(&AgentRefusal::NotApproved.to_string()));
            return;
        }
        let row = self.archive.message(&chat, &message).ok().flatten();
        let Some(mut row) = row else {
            let _ = reply.send(refusal("no such message in this chat"));
            return;
        };
        let Some(media) = row.content.media_at_mut(card) else {
            let _ = reply.send(refusal("this message has no such attachment"));
            return;
        };
        if let Some(path) = media.path.take().filter(|path| path.is_file()) {
            let _ = reply.send(Ok(path));
            return;
        }
        if !media.is_within_download_limit() {
            let _ = reply.send(refusal(super::ATTACHMENT_LIMIT_ERROR));
            return;
        }
        self.agent
            .downloads
            .entry((chat.clone(), message.clone(), card))
            .or_default()
            .push(reply);
        // Not `manual`: an agent's download keeps the automatic size limit
        // while it streams, whatever size the message declared.
        self.download_media_to(chat, message, card, false, true);
    }

    /// Keeps a transcript for a message of a chat agents may still read.
    pub(super) fn keep_agent_transcript(
        &mut self,
        chat: ChatId,
        message: String,
        transcript: crate::archive::AgentTranscript,
    ) {
        let chat = self.canonical_str(&chat);
        let readable = self
            .archive
            .chat(&chat)
            .ok()
            .flatten()
            .is_some_and(|row| !row.locked)
            && self
                .archive
                .agent_access(&chat)
                .is_ok_and(|access| access.read);
        if !readable {
            return;
        }
        if let Err(error) =
            self.archive
                .put_agent_transcript(&chat, &message, &transcript, crate::util::now())
        {
            log::warn!("could not keep a transcript: {error}");
        }
    }

    /// Answers the agents waiting for an attachment whose download settled.
    pub(super) fn agent_downloaded(
        &mut self,
        chat: &str,
        id: &str,
        card: Option<usize>,
        result: &DownloadResult,
    ) {
        let key = (chat.to_owned(), id.to_owned(), card);
        for reply in self.agent.downloads.remove(&key).unwrap_or_default() {
            let _ = reply.send(result.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::receipt_tests::worker;
    use super::*;

    const READ: AgentAccess = AgentAccess {
        read: true,
        auto_send: false,
    };

    fn ready_chat(worker: &mut Worker, chat: &str) {
        worker.archive.ensure_chat(chat, "Ana").unwrap();
    }

    #[test]
    fn a_reply_needs_the_chat_approved_and_unlocked() {
        let (mut worker, _events, _commands, _runtime) = worker();
        let chat = "5511@s.whatsapp.net";
        ready_chat(&mut worker, chat);
        let send = |worker: &mut Worker, approval| {
            worker.agent_send_text(chat.to_owned(), "hi".to_owned(), None, approval)
        };
        assert_eq!(
            send(&mut worker, AgentApproval::Owner),
            Err(AgentRefusal::NotApproved)
        );
        worker.set_agent_access(chat.to_owned(), READ);
        assert_eq!(
            send(&mut worker, AgentApproval::AutoSend),
            Err(AgentRefusal::AutoSendOff)
        );
        // Approved, it reaches the network check, which a test has no
        // connection for: refused there, nothing filed.
        assert_eq!(
            send(&mut worker, AgentApproval::Owner),
            Err(AgentRefusal::Offline)
        );
        assert!(worker.archive.messages(chat, None, 10).unwrap().is_empty());
        worker.archive.set_locked(chat, true).unwrap();
        assert_eq!(
            send(&mut worker, AgentApproval::Owner),
            Err(AgentRefusal::Locked)
        );
        worker.archive.set_locked(chat, false).unwrap();
        worker.privacy_ready = false;
        assert_eq!(
            send(&mut worker, AgentApproval::Owner),
            Err(AgentRefusal::NotReady)
        );
    }

    #[test]
    fn a_reply_never_mentions_everyone() {
        let (mut worker, _events, _commands, _runtime) = worker();
        let chat = "120363@g.us";
        ready_chat(&mut worker, chat);
        worker.set_agent_access(chat.to_owned(), READ);
        for text in ["@all look", "@todos olhem"] {
            assert_eq!(
                worker.agent_send_text(
                    chat.to_owned(),
                    text.to_owned(),
                    None,
                    AgentApproval::Owner
                ),
                Err(AgentRefusal::MentionsEveryone)
            );
        }
    }

    #[test]
    fn the_window_hears_of_readiness_and_permissions_once_each() {
        let (mut worker, events, _commands, _runtime) = worker();
        worker.sync_agent_state();
        worker.sync_agent_state();
        let seen: Vec<_> = events.try_iter().collect();
        assert!(matches!(
            seen.as_slice(),
            [Event::AgentReady(true), Event::AgentAccess(access)] if access.is_empty()
        ));
        worker.set_agent_access("1@s.whatsapp.net".to_owned(), READ);
        let seen: Vec<_> = events.try_iter().collect();
        assert!(matches!(
            seen.as_slice(),
            [Event::AgentAccess(access)] if access.len() == 1
        ));
        worker.privacy_ready = false;
        worker.sync_agent_state();
        assert!(matches!(
            events.try_iter().collect::<Vec<_>>().as_slice(),
            [Event::AgentReady(false)]
        ));
    }

    fn attachment(worker: &mut Worker, chat: &str, id: &str, size: u64, path: Option<PathBuf>) {
        let message = crate::model::Message {
            id: id.to_owned(),
            chat: chat.to_owned(),
            sender: chat.to_owned(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            content: crate::model::Content::Document {
                media: crate::model::Media {
                    mime: "application/pdf".into(),
                    size,
                    width: None,
                    height: None,
                    album: None,
                    path,
                    state: Default::default(),
                },
                file_name: "a.pdf".into(),
                caption: None,
                pages: None,
            },
            status: crate::model::Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        worker.archive.insert_message(&message, None).unwrap();
    }

    fn fetch(worker: &mut Worker, chat: &str, id: &str) -> Option<DownloadResult> {
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        worker.agent_download(chat.to_owned(), id.to_owned(), None, reply);
        answer.try_recv().ok()
    }

    #[test]
    fn an_agent_download_needs_the_chat_approved_unlocked_and_ready() {
        let (mut worker, _events, _commands, _runtime) = worker();
        let chat = "5511@s.whatsapp.net";
        ready_chat(&mut worker, chat);
        let file = worker.dirs.media_cache_dir().join("kept.pdf");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"%PDF").unwrap();
        attachment(&mut worker, chat, "kept", 4, Some(file.clone()));
        attachment(&mut worker, chat, "far", 4, None);
        attachment(&mut worker, chat, "huge", 65 * 1024 * 1024, None);

        let refused = fetch(&mut worker, chat, "kept").unwrap().unwrap_err();
        assert!(refused.contains("not allowed"), "{refused}");
        worker.set_agent_access(chat.to_owned(), READ);
        assert_eq!(fetch(&mut worker, chat, "kept"), Some(Ok(file)));
        assert!(fetch(&mut worker, chat, "nothing").unwrap().is_err());
        let limited = fetch(&mut worker, chat, "huge").unwrap().unwrap_err();
        assert_eq!(limited, super::super::ATTACHMENT_LIMIT_ERROR);
        // Without a connection the download settles at once, and the agent
        // waiting for it hears so.
        let offline = fetch(&mut worker, chat, "far").unwrap().unwrap_err();
        assert!(offline.contains("Not connected"), "{offline}");
        assert!(worker.agent.downloads.is_empty());

        worker.archive.set_locked(chat, true).unwrap();
        assert_eq!(
            fetch(&mut worker, chat, "kept"),
            Some(Err("no such chat".into()))
        );
        worker.archive.set_locked(chat, false).unwrap();
        worker.privacy_ready = false;
        assert!(fetch(&mut worker, chat, "kept").unwrap().is_err());
    }

    #[test]
    fn every_agent_waiting_hears_when_a_download_settles() {
        let (mut worker, _events, _commands, _runtime) = worker();
        let key = ("1@s.whatsapp.net".to_owned(), "m".to_owned(), None);
        let (first, mut one) = tokio::sync::oneshot::channel();
        let (second, mut two) = tokio::sync::oneshot::channel();
        worker
            .agent
            .downloads
            .insert(key.clone(), vec![first, second]);
        worker.agent_downloaded(&key.0, &key.1, Some(0), &Ok(PathBuf::from("x")));
        assert!(one.try_recv().is_err(), "another card answered");
        worker.agent_downloaded(&key.0, &key.1, None, &Ok(PathBuf::from("x")));
        assert_eq!(one.try_recv().unwrap(), Ok(PathBuf::from("x")));
        assert_eq!(two.try_recv().unwrap(), Ok(PathBuf::from("x")));
    }

    #[test]
    fn a_transcript_is_kept_only_where_agents_may_read() {
        let (mut worker, _events, _commands, _runtime) = worker();
        let chat = "5511@s.whatsapp.net";
        ready_chat(&mut worker, chat);
        attachment(&mut worker, chat, "ptt", 4, None);
        let heard = crate::archive::AgentTranscript {
            text: "hi".into(),
            language: Some("en".into()),
            model: "m".into(),
        };
        worker.keep_agent_transcript(chat.into(), "ptt".into(), heard.clone());
        assert_eq!(worker.archive.agent_transcript(chat, "ptt").unwrap(), None);
        worker.set_agent_access(chat.to_owned(), READ);
        worker.keep_agent_transcript(chat.into(), "ptt".into(), heard.clone());
        assert_eq!(
            worker.archive.agent_transcript(chat, "ptt").unwrap(),
            Some(heard)
        );
    }
}
