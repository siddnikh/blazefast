//! Replies and read requests waiting for the owner, in memory only.
//!
//! Each has a random id the agent asks about. One waiting item is taken out
//! of the queue by the first choice made for it, so a second click, or Send
//! and then Always allow, can never act on it twice.

use std::time::{Duration, Instant};

use crate::model::{AccountId, ChatId};

/// How long an item waits for the owner.
pub const WAIT: Duration = Duration::from_secs(30 * 60);
/// How long an answered item can still be asked about.
const KEEP: Duration = Duration::from_secs(2 * 60 * 60);
/// Replies one chat may have waiting at once.
pub const PER_CHAT: usize = 5;
/// Replies, or read requests, waiting at once across every chat.
pub const TOTAL: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyStatus {
    Waiting,
    Sending,
    Sent(String),
    Discarded,
    Expired,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessStatus {
    Waiting,
    Allowed,
    Denied,
    Expired,
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub id: String,
    pub account: AccountId,
    pub chat: ChatId,
    pub text: String,
    pub quoting: Option<String>,
    pub created: Instant,
    pub status: ReplyStatus,
    answered: Option<Instant>,
}

#[derive(Clone, Debug)]
pub struct AccessRequest {
    pub id: String,
    pub account: AccountId,
    pub chat: ChatId,
    pub created: Instant,
    pub status: AccessStatus,
    answered: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Full {
    Chat,
    Everywhere,
}

#[derive(Debug, Default)]
pub struct Store {
    replies: Vec<Reply>,
    access: Vec<AccessRequest>,
}

/// A fresh id an agent cannot guess.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 12];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock-based id is still unique; it only stops being secret, and
        // ids are not what guards a send.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes.copy_from_slice(&nanos.to_le_bytes()[..12]);
    }
    let mut id = String::from(prefix);
    for byte in bytes {
        id.push_str(&format!("{byte:02x}"));
    }
    id
}

impl Store {
    pub fn add_reply(
        &mut self,
        account: AccountId,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        now: Instant,
    ) -> Result<String, Full> {
        let waiting = self.waiting_replies().count();
        if waiting >= TOTAL {
            return Err(Full::Everywhere);
        }
        let here = self
            .waiting_replies()
            .filter(|reply| reply.account == account && reply.chat == chat)
            .count();
        if here >= PER_CHAT {
            return Err(Full::Chat);
        }
        let id = new_id("reply-");
        self.replies.push(Reply {
            id: id.clone(),
            account,
            chat,
            text,
            quoting,
            created: now,
            status: ReplyStatus::Waiting,
            answered: None,
        });
        Ok(id)
    }

    /// Asks to read a chat, or returns the request already waiting for it.
    pub fn add_access(
        &mut self,
        account: AccountId,
        chat: ChatId,
        now: Instant,
    ) -> Result<String, Full> {
        if let Some(request) = self
            .waiting_access()
            .find(|request| request.account == account && request.chat == chat)
        {
            return Ok(request.id.clone());
        }
        if self.waiting_access().count() >= TOTAL {
            return Err(Full::Everywhere);
        }
        let id = new_id("access-");
        self.access.push(AccessRequest {
            id: id.clone(),
            account,
            chat,
            created: now,
            status: AccessStatus::Waiting,
            answered: None,
        });
        Ok(id)
    }

    pub fn reply(&self, id: &str) -> Option<&Reply> {
        self.replies.iter().find(|reply| reply.id == id)
    }

    pub fn access(&self, id: &str) -> Option<&AccessRequest> {
        self.access.iter().find(|request| request.id == id)
    }

    /// Oldest first.
    pub fn waiting_replies(&self) -> impl Iterator<Item = &Reply> {
        self.replies
            .iter()
            .filter(|reply| reply.status == ReplyStatus::Waiting)
    }

    /// Oldest first.
    pub fn waiting_access(&self) -> impl Iterator<Item = &AccessRequest> {
        self.access
            .iter()
            .filter(|request| request.status == AccessStatus::Waiting)
    }

    /// Takes a waiting reply to send it: it is `Sending` from now on, and no
    /// other choice can act on it.
    pub fn take_reply(&mut self, id: &str, now: Instant) -> Option<Reply> {
        self.expire(now);
        let reply = self
            .replies
            .iter_mut()
            .find(|reply| reply.id == id && reply.status == ReplyStatus::Waiting)?;
        reply.status = ReplyStatus::Sending;
        Some(reply.clone())
    }

    /// Settles a reply: sent, failed, or discarded. Only a reply that is
    /// waiting or sending changes.
    pub fn settle_reply(&mut self, id: &str, status: ReplyStatus, now: Instant) -> bool {
        let Some(reply) = self.replies.iter_mut().find(|reply| {
            reply.id == id && matches!(reply.status, ReplyStatus::Waiting | ReplyStatus::Sending)
        }) else {
            return false;
        };
        reply.status = status;
        reply.answered = Some(now);
        true
    }

    /// Answers a waiting read request.
    pub fn answer_access(&mut self, id: &str, allow: bool, now: Instant) -> Option<AccessRequest> {
        self.expire(now);
        let request = self
            .access
            .iter_mut()
            .find(|request| request.id == id && request.status == AccessStatus::Waiting)?;
        request.status = if allow {
            AccessStatus::Allowed
        } else {
            AccessStatus::Denied
        };
        request.answered = Some(now);
        Some(request.clone())
    }

    /// Fails every waiting reply in a chat the owner took access away from.
    pub fn fail_chat(&mut self, account: &AccountId, chat: &str, reason: &str, now: Instant) {
        for reply in &mut self.replies {
            if reply.account == *account
                && reply.chat == chat
                && reply.status == ReplyStatus::Waiting
            {
                reply.status = ReplyStatus::Failed(reason.to_owned());
                reply.answered = Some(now);
            }
        }
    }

    /// Forgets an account that was removed.
    pub fn forget_account(&mut self, account: &AccountId) {
        self.replies.retain(|reply| reply.account != *account);
        self.access.retain(|request| request.account != *account);
    }

    /// Expires what waited too long and forgets what was answered long ago.
    /// Whether anything waiting expired.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut expired = false;
        for reply in &mut self.replies {
            if reply.status == ReplyStatus::Waiting && now.duration_since(reply.created) >= WAIT {
                reply.status = ReplyStatus::Expired;
                reply.answered = Some(now);
                expired = true;
            }
        }
        for request in &mut self.access {
            if request.status == AccessStatus::Waiting
                && now.duration_since(request.created) >= WAIT
            {
                request.status = AccessStatus::Expired;
                request.answered = Some(now);
                expired = true;
            }
        }
        let fresh = |answered: Option<Instant>| {
            answered.is_none_or(|answered| now.duration_since(answered) < KEEP)
        };
        self.replies.retain(|reply| fresh(reply.answered));
        self.access.retain(|request| fresh(request.answered));
        expired
    }

    /// When the oldest waiting item expires, so a window that sleeps between
    /// events wakes to take it out of the menu.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.waiting_replies()
            .map(|reply| reply.created)
            .chain(self.waiting_access().map(|request| request.created))
            .min()
            .map(|created| created + WAIT)
    }

    /// Forgets everything, as when the server stops.
    pub fn clear(&mut self) {
        self.replies.clear();
        self.access.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountId {
        AccountId::first()
    }

    #[test]
    fn a_reply_is_acted_on_once() {
        let mut store = Store::default();
        let now = Instant::now();
        let id = store
            .add_reply(account(), "1@s.whatsapp.net".into(), "hi".into(), None, now)
            .unwrap();
        assert!(id.starts_with("reply-") && id.len() > 20);
        let taken = store.take_reply(&id, Instant::now()).unwrap();
        assert_eq!(taken.chat, "1@s.whatsapp.net");
        assert!(store.take_reply(&id, Instant::now()).is_none());
        assert!(store.settle_reply(&id, ReplyStatus::Sent("m1".into()), now));
        assert!(!store.settle_reply(&id, ReplyStatus::Discarded, now));
        assert_eq!(
            store.reply(&id).unwrap().status,
            ReplyStatus::Sent("m1".into())
        );
    }

    #[test]
    fn a_chat_holds_at_most_five_waiting_replies() {
        let mut store = Store::default();
        let now = Instant::now();
        for _ in 0..PER_CHAT {
            store
                .add_reply(account(), "1@s.whatsapp.net".into(), "x".into(), None, now)
                .unwrap();
        }
        assert_eq!(
            store.add_reply(account(), "1@s.whatsapp.net".into(), "x".into(), None, now),
            Err(Full::Chat)
        );
        assert!(
            store
                .add_reply(account(), "2@s.whatsapp.net".into(), "x".into(), None, now)
                .is_ok()
        );
    }

    #[test]
    fn waiting_items_expire_and_answered_ones_are_forgotten_later() {
        let mut store = Store::default();
        let start = Instant::now();
        let reply = store
            .add_reply(
                account(),
                "1@s.whatsapp.net".into(),
                "x".into(),
                None,
                start,
            )
            .unwrap();
        let access = store
            .add_access(account(), "1@s.whatsapp.net".into(), start)
            .unwrap();
        assert_eq!(
            store
                .add_access(account(), "1@s.whatsapp.net".into(), start)
                .unwrap(),
            access
        );
        assert!(!store.expire(start + WAIT / 2));
        // Acting on an item checks its age, whether or not a frame expired it.
        assert!(store.take_reply(&reply, start + WAIT).is_none());
        assert!(store.answer_access(&access, true, start + WAIT).is_none());
        assert_eq!(store.reply(&reply).unwrap().status, ReplyStatus::Expired);
        assert_eq!(store.access(&access).unwrap().status, AccessStatus::Expired);
        store.expire(start + WAIT + KEEP);
        assert!(store.reply(&reply).is_none());
    }

    #[test]
    fn taking_access_away_fails_that_chats_waiting_replies() {
        let mut store = Store::default();
        let now = Instant::now();
        let here = store
            .add_reply(account(), "1@s.whatsapp.net".into(), "x".into(), None, now)
            .unwrap();
        let there = store
            .add_reply(account(), "2@s.whatsapp.net".into(), "x".into(), None, now)
            .unwrap();
        store.fail_chat(&account(), "1@s.whatsapp.net", "revoked", now);
        assert_eq!(
            store.reply(&here).unwrap().status,
            ReplyStatus::Failed("revoked".into())
        );
        assert_eq!(store.reply(&there).unwrap().status, ReplyStatus::Waiting);
    }
}
