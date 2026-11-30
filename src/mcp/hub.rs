//! State the MCP server and the window share.
//!
//! The window registers each account, says whether BlazeFast is locked, and
//! records the owner's choices. The server reads chats through a read-only
//! archive connection per account, queues replies and read requests, and
//! sends only replies a chat lets go out without asking.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use super::AgentSender;
use super::handles::Handles;
use super::pending::Store;
use super::transcribe::Transcriber;
use crate::archive::{AgentAccess, Archive};
use crate::model::{AccountId, ChatId};

/// Tool calls the server answers per minute, across every agent.
pub const CALLS_PER_MINUTE: usize = 120;
/// Replies sent or queued, and read requests, per minute.
pub const SENDS_PER_MINUTE: usize = 10;
/// Attachments agents may have downloaded, per minute and per day.
pub const DOWNLOADS_PER_MINUTE: usize = 10;
pub const DOWNLOADS_PER_DAY: usize = 200;
/// How long `get_attachment` waits for a download before saying it is still
/// under way.
pub const DOWNLOAD_WAIT: Duration = Duration::from_secs(45);

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// That a message arrived; no content. Waiting agents look in the archive.
#[derive(Clone, Debug)]
pub struct Notice {
    pub account: AccountId,
    pub chat: ChatId,
}

pub type ReaderOpener = dyn Fn(&Path) -> anyhow::Result<Archive> + Send + Sync;

pub struct AccountEntry {
    pub id: AccountId,
    pub name: String,
    pub archive: PathBuf,
    /// Locked chats are known, so this account may be shown at all.
    pub ready: bool,
    pub sender: AgentSender,
    /// The permissions as the worker last reported them.
    heard: HashMap<ChatId, AgentAccess>,
    /// The owner's latest choice for chats the worker has not confirmed yet.
    /// Nothing is allowed beyond it meanwhile, so a revoke applies at once.
    chosen: HashMap<ChatId, AgentAccess>,
    reader: Option<Arc<Mutex<Archive>>>,
}

impl AccountEntry {
    pub fn new(id: AccountId, name: String, archive: PathBuf, sender: AgentSender) -> Self {
        Self {
            id,
            name,
            archive,
            ready: false,
            sender,
            heard: HashMap::new(),
            chosen: HashMap::new(),
            reader: None,
        }
    }

    /// What the owner allows in `chat`, as far as anyone can tell now.
    pub fn access(&self, chat: &str) -> AgentAccess {
        let heard = self.heard.get(chat).copied().unwrap_or_default();
        match self.chosen.get(chat) {
            Some(chosen) => heard.meet(*chosen),
            None => heard,
        }
    }

    /// Whether the owner's choice still caps `access`, which the archive
    /// holds, for `chat`.
    pub fn cap(&self, chat: &str, access: AgentAccess) -> AgentAccess {
        match self.chosen.get(chat) {
            Some(chosen) => access.meet(*chosen),
            None => access,
        }
    }

    pub fn approved_chats(&self) -> impl Iterator<Item = (&ChatId, AgentAccess)> {
        self.heard
            .keys()
            .map(|chat| (chat, self.access(chat)))
            .filter(|(_, access)| access.read)
    }

    fn heard(&mut self, access: Vec<(ChatId, AgentAccess)>) {
        self.heard = access.into_iter().collect();
        let heard = &self.heard;
        self.chosen
            .retain(|chat, chosen| !heard.get(chat).copied().unwrap_or_default().within(*chosen));
    }
}

#[derive(Default)]
pub struct Limits {
    calls: VecDeque<Instant>,
    sends: VecDeque<Instant>,
    downloads: VecDeque<Instant>,
}

impl Limits {
    fn trim(window: &mut VecDeque<Instant>, span: Duration, now: Instant) {
        while window
            .front()
            .is_some_and(|at| now.duration_since(*at) >= span)
        {
            window.pop_front();
        }
    }

    fn take(window: &mut VecDeque<Instant>, cap: usize, now: Instant) -> bool {
        Self::trim(window, MINUTE, now);
        if window.len() >= cap {
            return false;
        }
        window.push_back(now);
        true
    }

    pub fn call(&mut self, now: Instant) -> bool {
        Self::take(&mut self.calls, CALLS_PER_MINUTE, now)
    }

    pub fn send(&mut self, now: Instant) -> bool {
        Self::take(&mut self.sends, SENDS_PER_MINUTE, now)
    }

    /// Takes one download, or says which limit is reached. The window keeps
    /// a day of them, the minute's being the newest.
    pub fn download(&mut self, now: Instant) -> Result<(), &'static str> {
        Self::trim(&mut self.downloads, DAY, now);
        if self.downloads.len() >= DOWNLOADS_PER_DAY {
            return Err("Agents have downloaded as many attachments as they may today.");
        }
        let minute = self
            .downloads
            .iter()
            .rev()
            .take_while(|at| now.duration_since(**at) < MINUTE)
            .count();
        if minute >= DOWNLOADS_PER_MINUTE {
            return Err("Too many attachment downloads. Wait a minute.");
        }
        self.downloads.push_back(now);
        Ok(())
    }
}

/// An attachment of an account: its chat, its message and a card's index.
pub type Fetch = (AccountId, ChatId, String, Option<usize>);

#[derive(Default)]
pub struct State {
    pub accounts: Vec<AccountEntry>,
    pub active: Option<AccountId>,
    pub app_locked: bool,
    pub pending: Store,
    pub limits: Limits,
    /// Attachments being downloaded for agents, counted once however often
    /// an agent asks while they arrive.
    pub fetching: std::collections::HashSet<Fetch>,
    /// How long `get_attachment` waits for a download; [`DOWNLOAD_WAIT`]
    /// unless a test shortens it.
    pub download_wait: Option<Duration>,
    /// Bumped whenever something waiting for the owner changes.
    pub generation: u64,
}

impl State {
    pub fn account(&self, id: &AccountId) -> Option<&AccountEntry> {
        self.accounts.iter().find(|account| account.id == *id)
    }

    pub fn account_mut(&mut self, id: &AccountId) -> Option<&mut AccountEntry> {
        self.accounts.iter_mut().find(|account| account.id == *id)
    }
}

pub struct Shared {
    state: Mutex<State>,
    notices: broadcast::Sender<Notice>,
    wake: Box<dyn Fn() + Send + Sync>,
    open_reader: Box<ReaderOpener>,
    handles: Mutex<Option<Arc<Handles>>>,
    transcriber: Mutex<Arc<Transcriber>>,
}

impl Shared {
    pub fn new(wake: impl Fn() + Send + Sync + 'static, open_reader: Box<ReaderOpener>) -> Self {
        Self {
            state: Mutex::new(State::default()),
            notices: broadcast::channel(64).0,
            wake: Box::new(wake),
            open_reader,
            handles: Mutex::new(None),
            transcriber: Mutex::new(Arc::new(Transcriber::local(Vec::new()))),
        }
    }

    pub fn transcriber(&self) -> Arc<Transcriber> {
        Arc::clone(&self.transcriber.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub fn set_transcriber(&self, transcriber: Transcriber) {
        *self.transcriber.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(transcriber);
    }

    pub fn set_handles(&self, handles: Handles) {
        *self.handles.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(handles));
    }

    /// How agents name chats and people, once the server has its key.
    pub fn handles(&self) -> Option<Arc<Handles>> {
        self.handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Brings the window round to show what now waits for the owner.
    pub fn wake(&self) {
        (self.wake)();
    }

    pub fn notify(&self, notice: Notice) {
        let _ = self.notices.send(notice);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Notice> {
        self.notices.subscribe()
    }

    /// Records the permissions an account's worker reported.
    pub fn heard_access(&self, account: &AccountId, access: Vec<(ChatId, AgentAccess)>) {
        let mut state = self.state();
        if let Some(entry) = state.account_mut(account) {
            entry.heard(access);
        }
        state.generation += 1;
    }

    /// Records the owner's choice before the worker has stored it. Taking
    /// read access away fails that chat's waiting replies.
    pub fn choose_access(&self, account: &AccountId, chat: &str, access: AgentAccess) {
        let access = access.normalized();
        let mut state = self.state();
        if let Some(entry) = state.account_mut(account) {
            entry.chosen.insert(chat.to_owned(), access);
        }
        if !access.read {
            state.pending.fail_chat(
                account,
                chat,
                "the owner took away access to this chat",
                Instant::now(),
            );
        }
        state.generation += 1;
    }

    /// The account's read-only archive connection, opened once.
    pub fn reader(&self, account: &AccountId) -> anyhow::Result<Arc<Mutex<Archive>>> {
        let path = {
            let state = self.state();
            let entry = state
                .account(account)
                .ok_or_else(|| anyhow::anyhow!("no such account"))?;
            if let Some(reader) = &entry.reader {
                return Ok(Arc::clone(reader));
            }
            entry.archive.clone()
        };
        let reader = Arc::new(Mutex::new((self.open_reader)(&path)?));
        let mut state = self.state();
        let entry = state
            .account_mut(account)
            .ok_or_else(|| anyhow::anyhow!("no such account"))?;
        Ok(Arc::clone(entry.reader.get_or_insert(reader)))
    }

    /// Drops an account and its archive connection, before its folders go.
    pub fn forget_account(&self, account: &AccountId) {
        let mut state = self.state();
        state.accounts.retain(|entry| entry.id != *account);
        state.pending.forget_account(account);
        if state.active.as_ref() == Some(account) {
            state.active = None;
        }
        state.generation += 1;
        drop(state);
        if let Some(handles) = self.handles() {
            handles.forget_account(account);
        }
    }

    /// Closes every archive connection, as when the server stops.
    pub fn close_readers(&self) {
        for entry in &mut self.state().accounts {
            entry.reader = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: AgentAccess = AgentAccess {
        read: true,
        auto_send: false,
    };
    const AUTO: AgentAccess = AgentAccess {
        read: true,
        auto_send: true,
    };

    fn entry() -> AccountEntry {
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        AccountEntry::new(
            AccountId::first(),
            "Me".into(),
            PathBuf::from("archive.db"),
            AgentSender::for_test(commands),
        )
    }

    #[test]
    fn a_revoke_applies_before_the_worker_confirms_it() {
        let mut entry = entry();
        let chat = "1@s.whatsapp.net".to_owned();
        entry.heard(vec![(chat.clone(), AUTO)]);
        entry.chosen.insert(chat.clone(), READ);
        assert_eq!(entry.access(&chat), READ);
        // A report from before the worker stored the choice changes nothing.
        entry.heard(vec![(chat.clone(), AUTO)]);
        assert_eq!(entry.access(&chat), READ);
        entry.heard(vec![(chat.clone(), READ)]);
        assert!(entry.chosen.is_empty());
        assert_eq!(entry.access(&chat), READ);
    }

    #[test]
    fn a_grant_waits_for_the_worker() {
        let mut entry = entry();
        let chat = "1@s.whatsapp.net".to_owned();
        entry.chosen.insert(chat.clone(), READ);
        assert_eq!(entry.access(&chat), AgentAccess::default());
        entry.heard(vec![(chat.clone(), READ)]);
        assert_eq!(entry.access(&chat), READ);
    }

    #[test]
    fn downloads_are_limited_per_minute_and_per_day() {
        let mut limits = Limits::default();
        let start = Instant::now();
        for _ in 0..DOWNLOADS_PER_MINUTE {
            assert!(limits.download(start).is_ok());
        }
        let refused = limits.download(start + Duration::from_secs(59));
        assert!(refused.unwrap_err().contains("minute"));
        let mut at = start;
        while limits.downloads.len() < DOWNLOADS_PER_DAY {
            at += Duration::from_secs(60);
            for _ in 0..DOWNLOADS_PER_MINUTE {
                if limits.download(at).is_err() {
                    break;
                }
            }
        }
        let refused = limits.download(at + Duration::from_secs(60));
        assert!(refused.unwrap_err().contains("today"));
        assert!(
            limits
                .download(start + DAY + Duration::from_secs(1))
                .is_ok()
        );
    }

    #[test]
    fn limits_count_a_sliding_minute() {
        let mut limits = Limits::default();
        let start = Instant::now();
        for _ in 0..SENDS_PER_MINUTE {
            assert!(limits.send(start));
        }
        assert!(!limits.send(start + Duration::from_secs(59)));
        assert!(limits.send(start + Duration::from_secs(60)));
    }
}
