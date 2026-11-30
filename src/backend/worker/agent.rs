//! The worker's side of AI agent access: the permissions table it alone
//! writes, and the last check before an agent's reply goes out.

use super::{Event, Worker};
use crate::archive::AgentAccess;
use crate::mcp::{AgentApproval, AgentRefusal};
use crate::model::ChatId;

/// What the window was last told, so it hears only of changes.
#[derive(Default)]
pub(super) struct AgentState {
    ready_sent: Option<bool>,
    access_sent: Option<Vec<(ChatId, AgentAccess)>>,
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

#[cfg(test)]
mod tests {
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
}
