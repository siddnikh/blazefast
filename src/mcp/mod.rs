//! A Model Context Protocol server inside BlazeFast, for AI agents the owner
//! runs on their own machines.
//!
//! Agents see a chat's messages only after the owner allowed it, once, for
//! that chat. Every reply waits for the owner unless they chose to let that
//! chat's replies go out without asking. Those choices are made only in the
//! window or the menu-bar item; nothing an agent sends can make them.

pub mod attachment;
pub mod handles;
pub mod hub;
pub mod media;
pub mod pending;
pub mod render;
pub mod server;
pub mod text;
pub mod token;
pub mod tools;
pub mod transcribe;
pub mod tray;
pub mod ui;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::archive::AgentAccess;
pub use crate::backend::AgentSender;
use crate::backend::Event;
use crate::model::{AccountId, ChatId};

/// The notification target of "an agent is waiting", an id no chat has.
pub const AGENT_TARGET: &str = "blazefast-agents";

/// The default port, on 127.0.0.1.
pub const DEFAULT_PORT: u16 = 8765;

/// The default port `tailscale serve` publishes the server on.
pub const DEFAULT_SERVE_PORT: u16 = 10443;

/// The server's settings, kept with BlazeFast's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    pub enabled: bool,
    pub port: u16,
    /// The tailnet name `tailscale serve` forwards from, such as
    /// `mini.example.ts.net`, accepted beside the loopback names.
    pub allowed_host: Option<String>,
    /// The HTTPS port `tailscale serve` answers on for the tailnet name.
    pub serve_port: u16,
    /// The AI agents page has been opened once, so the rail stops pointing
    /// at it.
    pub agents_seen: bool,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            allowed_host: None,
            serve_port: DEFAULT_SERVE_PORT,
            agents_seen: false,
        }
    }
}

/// Where the agent runs, which decides the address it reaches BlazeFast at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    /// On the machine BlazeFast runs on, through 127.0.0.1.
    Local,
    /// On another device of the owner's tailnet, through `tailscale serve`.
    Tailnet,
}

impl McpSettings {
    /// The tailnet name, when one is set.
    pub fn tailnet_name(&self) -> Option<&str> {
        self.allowed_host
            .as_deref()
            .map(str::trim)
            .filter(|host| !host.is_empty())
    }

    /// Where an agent most likely runs: on the tailnet once it has a name.
    pub fn reach(&self) -> Reach {
        match self.tailnet_name() {
            Some(_) => Reach::Tailnet,
            None => Reach::Local,
        }
    }

    /// The address an agent uses, with the server on `port`. A tailnet has
    /// none until it has a name.
    pub fn url(&self, reach: Reach, port: u16) -> Option<String> {
        match reach {
            Reach::Local => Some(format!("http://127.0.0.1:{port}{}", server::PATH)),
            Reach::Tailnet => self
                .tailnet_name()
                .map(|host| format!("https://{host}:{}{}", self.serve_port, server::PATH)),
        }
    }

    /// The command that publishes the server, on `port`, to the tailnet.
    pub fn serve_command(&self, port: u16) -> String {
        format!(
            "tailscale serve --bg --https={} http://127.0.0.1:{port}",
            self.serve_port
        )
    }
}

/// Shown in place of the token wherever it is hidden.
pub const MASK: &str = "••••";

/// The command that adds BlazeFast to Claude Code.
pub fn setup_command(url: &str, token: &str) -> String {
    format!(
        "claude mcp add --transport http blazefast {url} --header \"Authorization: Bearer {token}\""
    )
}

/// The command as the window shows it while the token is hidden.
pub fn masked_setup_command(url: &str) -> String {
    setup_command(url, MASK)
}

/// A choice the owner made about what agents may do. Only the window and
/// the menu-bar item make these.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentAction {
    SetAccess {
        account: AccountId,
        chat: ChatId,
        access: AgentAccess,
    },
    /// Sends a waiting reply; `always` also lets that chat's later replies
    /// go out without asking.
    Send {
        id: String,
        always: bool,
    },
    Discard(String),
    Answer {
        id: String,
        allow: bool,
    },
    /// Opens the window on everything waiting.
    Review,
    /// Copies the setup command for an agent there, or where one most
    /// likely runs.
    CopySetup(Option<Reach>),
    /// Takes every chat's access away on one account.
    RevokeAll(AccountId),
    /// Replaces the bearer token; agents must be set up again.
    NewToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    Running(u16),
    Failed(String),
}

/// One account as the window describes it to the server.
pub struct Linked {
    pub id: AccountId,
    pub name: String,
    pub archive: PathBuf,
    pub sender: AgentSender,
}

/// The window's handle on the MCP server and what it shares with it.
pub struct Hub {
    pub shared: Arc<hub::Shared>,
    running: Option<server::Running>,
    config: Option<server::Config>,
    token: Option<Zeroizing<String>>,
    pub status: Status,
    /// What the menu-bar item's agent slots hold.
    pub slots: tray::Slots,
    /// Waiting items a notification already announced.
    pub notified: HashSet<String>,
    /// What an account's worker said before the account was registered: it
    /// says each only once, until it changes.
    early: HashMap<AccountId, Early>,
    /// A sample server that never listens or touches the OS keyring.
    #[cfg(any(test, feature = "demo"))]
    demo: bool,
}

#[derive(Default)]
struct Early {
    ready: Option<bool>,
    access: Option<Vec<(ChatId, AgentAccess)>>,
}

impl Hub {
    /// A server whose transcriber looks for speech models under `state`
    /// first.
    pub fn new(wake: impl Fn() + Send + Sync + 'static, state: &std::path::Path) -> Self {
        let hub = Self::with_reader(wake, Box::new(crate::archive::Archive::export_reader));
        hub.shared
            .set_transcriber(transcribe::Transcriber::local(transcribe::model_dirs(
                state,
            )));
        hub
    }

    pub fn with_reader(
        wake: impl Fn() + Send + Sync + 'static,
        open_reader: Box<hub::ReaderOpener>,
    ) -> Self {
        Self {
            shared: Arc::new(hub::Shared::new(wake, open_reader)),
            running: None,
            config: None,
            token: None,
            status: Status::Off,
            slots: Default::default(),
            notified: HashSet::new(),
            early: HashMap::new(),
            #[cfg(any(test, feature = "demo"))]
            demo: false,
        }
    }

    /// Makes this a sample server, reported as running on `settings.port`
    /// with a made-up token: it never listens and never reads the keyring.
    #[cfg(any(test, feature = "demo"))]
    pub fn demo_running(&mut self, settings: &McpSettings) {
        self.demo = true;
        self.token = Some(Zeroizing::new("0123456789abcdef".repeat(4)));
        self.config = settings.enabled.then(|| server::Config {
            port: settings.port,
            allowed_host: settings.allowed_host.clone(),
        });
        self.status = match &self.config {
            Some(config) => Status::Running(config.port),
            None => Status::Off,
        };
    }

    /// Follows the accounts, the app lock and the settings. Cheap when
    /// nothing changed, so it runs every frame.
    pub fn sync(
        &mut self,
        accounts: impl Iterator<Item = Linked>,
        active: &AccountId,
        app_locked: bool,
        settings: &McpSettings,
    ) {
        {
            let mut state = self.shared.state();
            let mut seen = Vec::new();
            for linked in accounts {
                seen.push(linked.id.clone());
                match state.account_mut(&linked.id) {
                    Some(entry) => entry.name = linked.name,
                    None => {
                        let mut entry = hub::AccountEntry::new(
                            linked.id,
                            linked.name,
                            linked.archive,
                            linked.sender,
                        );
                        let early = self.early.remove(&entry.id).unwrap_or_default();
                        entry.ready = early.ready.unwrap_or(false);
                        let id = entry.id.clone();
                        state.accounts.push(entry);
                        if let Some(access) = early.access {
                            drop(state);
                            self.shared.heard_access(&id, access);
                            state = self.shared.state();
                        }
                        state.generation += 1;
                    }
                }
            }
            state.accounts.retain(|entry| seen.contains(&entry.id));
            self.early.retain(|id, _| seen.contains(id));
            state.active = Some(active.clone());
            if state.app_locked != app_locked {
                state.app_locked = app_locked;
                state.generation += 1;
            }
            if state.pending.expire(Instant::now()) {
                state.generation += 1;
            }
        }
        let wanted = settings.enabled.then(|| server::Config {
            port: settings.port,
            allowed_host: settings.allowed_host.clone(),
        });
        if wanted != self.config {
            self.restart(wanted);
        }
    }

    fn restart(&mut self, wanted: Option<server::Config>) {
        self.stop();
        self.config = wanted.clone();
        let Some(config) = wanted else {
            return;
        };
        #[cfg(any(test, feature = "demo"))]
        if self.demo {
            self.status = Status::Running(config.port);
            return;
        }
        let token = match self.token() {
            Ok(token) => token,
            Err(error) => {
                log::warn!("the MCP server has no token: {error:#}");
                self.status = Status::Failed(format!("{error:#}"));
                return;
            }
        };
        let key =
            crate::archive::credential_store().and_then(|store| token::handle_key(store.as_ref()));
        match key {
            Ok(key) => self.shared.set_handles(handles::Handles::new(key)),
            Err(error) => {
                log::warn!("the MCP server has no handle key: {error:#}");
                self.status = Status::Failed(format!("{error:#}"));
                return;
            }
        }
        match server::start(Arc::clone(&self.shared), &config, token) {
            Ok(running) => {
                self.status = Status::Running(running.port);
                self.running = Some(running);
            }
            Err(error) => {
                log::warn!("the MCP server could not start: {error:#}");
                self.status = Status::Failed(format!("{error:#}"));
            }
        }
    }

    /// The bearer token, read from the OS keyring once.
    pub fn token(&mut self) -> anyhow::Result<Zeroizing<String>> {
        if let Some(token) = &self.token {
            return Ok(token.clone());
        }
        let store = crate::archive::credential_store()?;
        let token = token::load_or_create(store.as_ref())?;
        self.token = Some(token.clone());
        Ok(token)
    }

    /// The bearer token if it has been read already, as it has while the
    /// server runs. Never reads the keyring.
    pub fn cached_token(&self) -> Option<&str> {
        self.token.as_ref().map(|token| token.as_str())
    }

    /// Replaces the token in the OS keyring and restarts a running server
    /// with it, so the old one stops working at once.
    pub fn new_token(&mut self) -> anyhow::Result<()> {
        #[cfg(any(test, feature = "demo"))]
        if self.demo {
            self.token = Some(Zeroizing::new("fedcba9876543210".repeat(4)));
            return Ok(());
        }
        let store = crate::archive::credential_store()?;
        self.token = Some(token::replace(store.as_ref())?);
        let config = self.config.take();
        self.restart(config);
        Ok(())
    }

    /// Stops the server and forgets what waited for the owner: no agent can
    /// ask about it any more.
    pub fn stop(&mut self) {
        if self.running.take().is_some() {
            log::info!("MCP server stopped");
        }
        self.status = Status::Off;
        let mut state = self.shared.state();
        state.pending.clear();
        state.generation += 1;
        drop(state);
        self.shared.close_readers();
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn runtime(&self) -> Option<&tokio::runtime::Handle> {
        self.running.as_ref().map(server::Running::handle)
    }

    /// Takes the window's events about agents, and notes arrivals for
    /// agents waiting on them. Everything else passes through.
    pub fn observe(&mut self, origin: &AccountId, event: Event) -> Option<Event> {
        let known = self.shared.state().account(origin).is_some();
        match event {
            Event::AgentAccess(access) if !known => {
                self.early.entry(origin.clone()).or_default().access = Some(access);
                None
            }
            Event::AgentReady(ready) if !known => {
                self.early.entry(origin.clone()).or_default().ready = Some(ready);
                None
            }
            Event::AgentAccess(access) => {
                self.shared.heard_access(origin, access);
                None
            }
            Event::AgentReady(ready) => {
                let mut state = self.shared.state();
                if let Some(entry) = state.account_mut(origin) {
                    entry.ready = ready;
                }
                state.generation += 1;
                None
            }
            Event::Incoming { chat, message } => {
                self.shared.notify(hub::Notice {
                    account: origin.clone(),
                    chat: chat.clone(),
                });
                Some(Event::Incoming { chat, message })
            }
            event => Some(event),
        }
    }

    /// What agents may do in `chat`, for the info panel.
    pub fn access(&self, account: &AccountId, chat: &str) -> AgentAccess {
        self.shared
            .state()
            .account(account)
            .map(|entry| entry.access(chat))
            .unwrap_or_default()
    }

    pub fn forget_account(&self, account: &AccountId) {
        self.shared.forget_account(account);
    }
}

/// Who let an agent's reply go out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentApproval {
    /// The owner chose Send for this reply.
    Owner,
    /// The chat lets replies go out without asking.
    AutoSend,
}

/// Why an agent's reply did not go out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentRefusal {
    /// Locked chats are not known yet, or the account is not linked.
    NotReady,
    UnknownChat,
    Locked,
    Blocked,
    ReadOnly,
    NotApproved,
    AutoSendOff,
    MentionsEveryone,
    UnsafeText(&'static str),
    QuoteUnavailable,
    Offline,
    /// The account's worker is gone.
    Unavailable,
}

impl std::fmt::Display for AgentRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotReady => "BlazeFast is still syncing this account",
            Self::UnknownChat => "no such chat",
            Self::Locked => "no such chat",
            Self::Blocked => "this contact is blocked",
            Self::ReadOnly => "this chat is read-only",
            Self::NotApproved => "the owner has not allowed agents in this chat",
            Self::AutoSendOff => "replies in this chat need the owner's approval",
            Self::MentionsEveryone => "replies may not mention everyone",
            Self::UnsafeText(reason) => reason,
            Self::QuoteUnavailable => "the quoted message is unavailable",
            Self::Offline => "WhatsApp is not connected",
            Self::Unavailable => "the account is unavailable",
        })
    }
}

impl From<crate::backend::Refusal> for AgentRefusal {
    fn from(refusal: crate::backend::Refusal) -> Self {
        use crate::backend::Refusal;
        match refusal {
            Refusal::Blocked => Self::Blocked,
            Refusal::Offline => Self::Offline,
            Refusal::QuoteUnavailable => Self::QuoteUnavailable,
            Refusal::UnsupportedViewOnce => Self::Unavailable,
        }
    }
}

/// Where an attachment fetched for an agent landed, or why it did not.
pub type DownloadResult = Result<PathBuf, String>;
pub type DownloadReply = oneshot::Sender<DownloadResult>;

/// The message id a sent reply got, or why it did not go out.
pub type SendResult = Result<String, AgentRefusal>;
pub type SendReply = oneshot::Sender<SendResult>;
