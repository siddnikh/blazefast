//! The window's side of the MCP server: telling it about the accounts and
//! the app lock, and carrying out the owner's choices about agents.
//!
//! Every choice reaches the account it was made for by its id, never the
//! account on screen, and a reply goes only to the chat it was written for,
//! checked again here before the worker checks it once more.

use std::time::Instant;

use super::App;
use crate::archive::AgentAccess;
use crate::backend::Command;
use crate::mcp::pending::ReplyStatus;
use crate::mcp::tray::{AccessPart, AccessView, Click, ReplyPart, ReplyView, View};
use crate::mcp::{AGENT_TARGET, AgentAction, AgentApproval, Linked, Status};
use crate::model::{AccountId, Action, Dialog};

impl App {
    pub(super) fn sync_mcp(&mut self) {
        let locale = self.locale;
        let accounts = self.accounts.iter().map(|account| Linked {
            id: account.id.clone(),
            name: account.display_label(locale),
            archive: account.dirs.archive_db(),
            sender: account.backend.agent_sender(),
        });
        let active = self.accounts[self.active].id.clone();
        self.mcp.sync(
            accounts,
            &active,
            self.app_lock.is_locked(),
            &self.settings.mcp,
        );
        let view = self.agent_view();
        self.notify_agents_waiting(&view);
        let changed = self.mcp.slots.update(&view, Instant::now());
        if let Some(tray) = &mut self.tray {
            for entry in changed {
                tray.set_label(entry.id, crate::mcp::tray::platform_label(&entry.label));
                tray.set_visible(entry.id, entry.visible);
            }
        }
    }

    /// Opens or leaves the AI agents page. It takes the list column, as the
    /// archive does, so the other things the column can show step aside.
    pub(crate) fn show_agents_page(&mut self, show: bool) {
        if show && !self.show_agents {
            self.agents_page.token_shown = false;
        }
        self.show_agents = show;
        if !show {
            return;
        }
        self.sidebar_visible = true;
        self.show_starred = false;
        self.show_archived = false;
        if self.locked_folder {
            self.close_locked_folder();
            self.search.clear();
            self.search_hits.clear();
        }
        if !self.settings.mcp.agents_seen {
            self.settings.mcp.agents_seen = true;
            self.mark_settings_dirty();
        }
    }

    /// Whether anything waits for the owner's answer.
    pub(crate) fn agents_waiting(&self) -> bool {
        let state = self.mcp.shared.state();
        state.pending.waiting_replies().next().is_some()
            || state.pending.waiting_access().next().is_some()
    }

    /// The chat's name as this account's archive has it, never anything an
    /// agent wrote.
    pub(crate) fn agent_chat_name(&self, account: &AccountId, chat: &str) -> String {
        let Some(owner) = self.accounts.iter().find(|entry| entry.id == *account) else {
            return crate::i18n::gettext(self.locale, "an unknown chat").into_owned();
        };
        if owner.id == self.account().id && self.chat(chat).is_some() {
            return self.chat_title_of(chat);
        }
        match owner.chats.iter().find(|row| row.id == chat) {
            Some(row) if !row.name.trim().is_empty() => row.name.clone(),
            Some(_) => format!("+{}", chat.split('@').next().unwrap_or_default()),
            None => crate::i18n::gettext(self.locale, "an unknown chat").into_owned(),
        }
    }

    /// Everything waiting for the owner, oldest first, named from the
    /// archive.
    pub(crate) fn agent_view(&self) -> View {
        let (replies, access, locked) = {
            let state = self.mcp.shared.state();
            let replies: Vec<_> = state
                .pending
                .waiting_replies()
                .map(|reply| {
                    (
                        reply.id.clone(),
                        reply.account.clone(),
                        reply.chat.clone(),
                        reply.text.clone(),
                    )
                })
                .collect();
            let access: Vec<_> = state
                .pending
                .waiting_access()
                .map(|request| {
                    (
                        request.id.clone(),
                        request.account.clone(),
                        request.chat.clone(),
                    )
                })
                .collect();
            (replies, access, state.app_locked)
        };
        View {
            running: match self.mcp.status {
                Status::Running(port) => Some(port),
                _ => None,
            },
            failed: matches!(self.mcp.status, Status::Failed(_)),
            locked,
            replies: replies
                .into_iter()
                .map(|(id, account, chat, text)| ReplyView {
                    id,
                    chat: self.agent_chat_name(&account, &chat),
                    text,
                })
                .collect(),
            access: access
                .into_iter()
                .map(|(id, account, chat)| AccessView {
                    id,
                    chat: self.agent_chat_name(&account, &chat),
                })
                .collect(),
        }
    }

    /// One notification when something new waits, naming nothing: the
    /// menu and the window show what it is.
    fn notify_agents_waiting(&mut self, view: &View) {
        let waiting: Vec<&str> = view
            .replies
            .iter()
            .map(|reply| reply.id.as_str())
            .chain(view.access.iter().map(|request| request.id.as_str()))
            .collect();
        let fresh = waiting.iter().any(|id| !self.mcp.notified.contains(*id));
        self.mcp
            .notified
            .retain(|id| waiting.contains(&id.as_str()));
        if !fresh {
            return;
        }
        self.mcp
            .notified
            .extend(waiting.iter().map(|id| (*id).to_owned()));
        if !self.account().settings.notifications {
            return;
        }
        let title = crate::i18n::gettext(self.locale, "BlazeFast").into_owned();
        let body = crate::i18n::gettext(self.locale, "An AI agent is waiting for your answer.")
            .into_owned();
        let waker = self.waker.clone();
        let sound = self.settings.message_sound.clone();
        let account = self.account().id.clone();
        self.notifications.show(
            title,
            body,
            None,
            sound,
            crate::notify::NotificationTarget {
                account,
                chat: AGENT_TARGET.to_owned(),
                message: None,
            },
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
            false,
        );
    }

    /// Answers a click on one of the menu's agent entries. Returns whether
    /// the entry was one.
    pub(super) fn agent_tray_click(&mut self, id: &str) -> bool {
        let Some(click) = crate::mcp::tray::click(id) else {
            return false;
        };
        let now = Instant::now();
        if !self.mcp.slots.shows(id) {
            return true;
        }
        let action = match click {
            Click::More => AgentAction::Review,
            Click::Copy => AgentAction::CopySetup(None),
            Click::Reply(slot, part) => {
                let Some(reply) = self.mcp.slots.reply_at(slot, now).map(str::to_owned) else {
                    return true;
                };
                match part {
                    ReplyPart::Info | ReplyPart::Text => return true,
                    ReplyPart::Send => AgentAction::Send {
                        id: reply,
                        always: false,
                    },
                    ReplyPart::Always => AgentAction::Send {
                        id: reply,
                        always: true,
                    },
                    ReplyPart::Review => AgentAction::Review,
                    ReplyPart::Discard => AgentAction::Discard(reply),
                }
            }
            Click::Access(slot, part) => {
                let Some(request) = self.mcp.slots.access_at(slot, now).map(str::to_owned) else {
                    return true;
                };
                match part {
                    AccessPart::Info => return true,
                    AccessPart::Allow => AgentAction::Answer {
                        id: request,
                        allow: true,
                    },
                    AccessPart::Deny => AgentAction::Answer {
                        id: request,
                        allow: false,
                    },
                }
            }
        };
        self.actions.push(Action::Agent(action));
        true
    }

    pub(super) fn apply_agent(&mut self, action: AgentAction) {
        match action {
            AgentAction::SetAccess {
                account,
                chat,
                access,
            } => self.set_agent_access(&account, &chat, access),
            AgentAction::Send { id, always } => self.send_agent_reply(&id, always),
            AgentAction::Discard(id) => {
                let mut state = self.mcp.shared.state();
                if state
                    .pending
                    .settle_reply(&id, ReplyStatus::Discarded, Instant::now())
                {
                    state.generation += 1;
                }
            }
            AgentAction::Answer { id, allow } => {
                let answered = {
                    let mut state = self.mcp.shared.state();
                    state.generation += 1;
                    state.pending.answer_access(&id, allow, Instant::now())
                };
                if allow && let Some(request) = answered {
                    let access = self.mcp.access(&request.account, &request.chat);
                    self.set_agent_access(
                        &request.account,
                        &request.chat,
                        AgentAccess {
                            read: true,
                            ..access
                        },
                    );
                }
            }
            AgentAction::Review => {
                self.dialog = Some(Dialog::AgentRequests);
                self.actions.push(Action::ShowWindow);
            }
            AgentAction::CopySetup(reach) => self.copy_mcp_setup(reach),
            AgentAction::RevokeAll(account) => {
                let allowed: Vec<_> = self
                    .mcp
                    .shared
                    .state()
                    .account(&account)
                    .map(|entry| {
                        entry
                            .approved_chats()
                            .map(|(chat, _)| chat.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for chat in allowed {
                    self.set_agent_access(&account, &chat, AgentAccess::default());
                }
            }
            AgentAction::NewToken => match self.mcp.new_token() {
                Ok(()) => self.toast(
                    crate::i18n::gettext(self.locale, "New token made. Set up your agents again.")
                        .into_owned(),
                ),
                Err(error) => {
                    log::warn!("could not replace the MCP token: {error:#}");
                    self.toast(
                        crate::i18n::gettext(self.locale, "The MCP token could not be replaced")
                            .into_owned(),
                    );
                }
            },
        }
    }

    fn set_agent_access(&mut self, account: &AccountId, chat: &str, access: AgentAccess) {
        let Some(owner) = self.accounts.iter().find(|entry| entry.id == *account) else {
            return;
        };
        self.mcp.shared.choose_access(account, chat, access);
        owner.backend.send(Command::SetAgentAccess {
            chat: chat.to_owned(),
            access,
        });
    }

    /// Why a reply may not go out now, checked against what the window
    /// knows of its account and chat.
    fn agent_reply_blocked(&self, account: &AccountId, chat: &str) -> Option<&'static str> {
        let Some(owner) = self.accounts.iter().find(|entry| entry.id == *account) else {
            return Some("the account is gone");
        };
        let state = self.mcp.shared.state();
        let Some(entry) = state.account(account) else {
            return Some("the account is gone");
        };
        if !entry.ready {
            return Some("BlazeFast is still loading this account");
        }
        if !entry.access(chat).read {
            return Some("the owner took away access to this chat");
        }
        match owner.chats.iter().find(|row| row.id == chat) {
            Some(row) if !row.locked && row.can_send() => None,
            Some(row) if row.locked => Some("the chat is locked"),
            Some(_) => Some("the chat is read-only"),
            None => Some("the chat is gone"),
        }
    }

    fn send_agent_reply(&mut self, id: &str, always: bool) {
        let Some(reply) = self
            .mcp
            .shared
            .state()
            .pending
            .take_reply(id, Instant::now())
        else {
            return;
        };
        let now = Instant::now();
        if let Some(reason) = self.agent_reply_blocked(&reply.account, &reply.chat) {
            let mut state = self.mcp.shared.state();
            state
                .pending
                .settle_reply(id, ReplyStatus::Failed(reason.into()), now);
            state.generation += 1;
            return;
        }
        if always {
            self.set_agent_access(
                &reply.account,
                &reply.chat,
                AgentAccess {
                    read: true,
                    auto_send: true,
                },
            );
        }
        let Some(owner) = self.accounts.iter().find(|entry| entry.id == reply.account) else {
            return;
        };
        let (answer, answered) = tokio::sync::oneshot::channel();
        owner.backend.send(Command::AgentSendText {
            chat: reply.chat.clone(),
            text: reply.text.clone(),
            quoting: reply.quoting.clone(),
            approval: AgentApproval::Owner,
            reply: answer,
        });
        self.mcp.shared.state().generation += 1;
        let shared = std::sync::Arc::clone(&self.mcp.shared);
        let id = reply.id.clone();
        let settle = move |result: Option<crate::mcp::SendResult>| {
            let status = match result {
                Some(Ok(message)) => ReplyStatus::Sent(message),
                Some(Err(refusal)) => ReplyStatus::Failed(refusal.to_string()),
                None => ReplyStatus::Failed("the account did not answer".into()),
            };
            let mut state = shared.state();
            state.pending.settle_reply(&id, status, Instant::now());
            state.generation += 1;
            drop(state);
            shared.wake();
        };
        match self.mcp.runtime() {
            Some(runtime) => {
                runtime.spawn(async move { settle(answered.await.ok()) });
            }
            None => {
                let spawned = std::thread::Builder::new()
                    .name("mcp-send".into())
                    .spawn(move || settle(answered.blocking_recv().ok()));
                if let Err(error) = spawned {
                    log::warn!("no thread to follow an agent's reply: {error}");
                }
            }
        }
    }

    /// Puts the `claude mcp add` command on the clipboard. The window may be
    /// closed, so this goes to the system clipboard directly.
    fn copy_mcp_setup(&mut self, reach: Option<crate::mcp::Reach>) {
        let Some(port) = (match self.mcp.status {
            crate::mcp::Status::Running(port) => Some(port),
            _ => None,
        }) else {
            self.toast(
                crate::i18n::gettext(self.locale, "Turn on the MCP server first").into_owned(),
            );
            return;
        };
        let token = match self.mcp.token() {
            Ok(token) => token,
            Err(error) => {
                log::warn!("could not read the MCP token: {error:#}");
                self.toast(
                    crate::i18n::gettext(self.locale, "The MCP token could not be read")
                        .into_owned(),
                );
                return;
            }
        };
        let reach = reach.unwrap_or_else(|| self.settings.mcp.reach());
        let Some(url) = self.settings.mcp.url(reach, port) else {
            self.toast(
                crate::i18n::gettext(self.locale, "Enter the tailnet name first").into_owned(),
            );
            return;
        };
        let command = zeroize::Zeroizing::new(crate::mcp::setup_command(&url, &token));
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(command.as_str()));
        match copied {
            Ok(()) => self.toast(crate::i18n::gettext(self.locale, "Copied").into_owned()),
            Err(error) => {
                log::warn!("could not copy the MCP setup command: {error}");
                self.toast(crate::i18n::gettext(self.locale, "Could not copy").into_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::backend::{Backend, Event};
    use crate::mcp::pending::ReplyStatus;
    use crate::model::Chat;

    const OPEN: &str = "1@s.whatsapp.net";
    const OTHER: &str = "2@s.whatsapp.net";
    const READ: AgentAccess = AgentAccess {
        read: true,
        auto_send: false,
    };

    fn app() -> (App, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let root = std::env::temp_dir().join(format!("blazefast-mcp-app-{}", std::process::id()));
        let mut app = App::headless(
            crate::paths::AppDirs::under(&root),
            crate::settings::Settings {
                check_for_updates: false,
                ..crate::settings::Settings::default()
            },
        )
        .0;
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.chats = vec![
            Chat::new(OPEN.into(), "Ana".into()),
            Chat::new(OTHER.into(), "Bo".into()),
        ];
        app.sync_mcp();
        let id = app.account().id.clone();
        assert!(app.mcp.observe(&id, Event::AgentReady(true)).is_none());
        let heard = Event::AgentAccess(vec![(OPEN.to_owned(), READ)]);
        assert!(app.mcp.observe(&id, heard).is_none());
        (app, commands)
    }

    fn wait(app: &App, reply: &str) -> ReplyStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = app
                .mcp
                .shared
                .state()
                .pending
                .reply(reply)
                .unwrap()
                .status
                .clone();
            if status != ReplyStatus::Sending || Instant::now() > deadline {
                return status;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn an_approved_reply_goes_to_the_chat_it_was_written_for() {
        let (mut app, mut commands) = app();
        let account = app.account().id.clone();
        app.open_chat(OTHER.into());
        let id = app
            .mcp
            .shared
            .state()
            .pending
            .add_reply(
                account,
                OPEN.into(),
                "On my way".into(),
                None,
                Instant::now(),
            )
            .unwrap();
        app.apply_agent(AgentAction::Send {
            id: id.clone(),
            always: false,
        });
        let sent: Vec<_> = std::iter::from_fn(|| commands.try_recv().ok()).collect();
        let reply = sent
            .into_iter()
            .find_map(|command| match command {
                Command::AgentSendText {
                    chat,
                    text,
                    approval,
                    reply,
                    ..
                } => {
                    assert_eq!((chat.as_str(), text.as_str()), (OPEN, "On my way"));
                    assert_eq!(approval, AgentApproval::Owner);
                    Some(reply)
                }
                _ => None,
            })
            .expect("no send");
        // A second click finds nothing left to send.
        app.apply_agent(AgentAction::Send {
            id: id.clone(),
            always: false,
        });
        assert!(commands.try_recv().is_err());
        reply.send(Ok("MSG1".into())).unwrap();
        assert_eq!(wait(&app, &id), ReplyStatus::Sent("MSG1".into()));
    }

    #[test]
    fn a_reply_in_a_chat_no_longer_allowed_is_not_sent() {
        let (mut app, mut commands) = app();
        let account = app.account().id.clone();
        let id = app
            .mcp
            .shared
            .state()
            .pending
            .add_reply(
                account.clone(),
                OPEN.into(),
                "hi".into(),
                None,
                Instant::now(),
            )
            .unwrap();
        app.apply_agent(AgentAction::SetAccess {
            account,
            chat: OPEN.into(),
            access: AgentAccess::default(),
        });
        app.apply_agent(AgentAction::Send {
            id: id.clone(),
            always: false,
        });
        let sent: Vec<_> = std::iter::from_fn(|| commands.try_recv().ok()).collect();
        assert!(sent.iter().any(
            |command| matches!(command, Command::SetAgentAccess { chat, .. } if chat == OPEN)
        ));
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, Command::AgentSendText { .. }))
        );
        assert!(matches!(
            app.mcp.shared.state().pending.reply(&id).unwrap().status,
            ReplyStatus::Failed(_)
        ));
    }

    #[test]
    fn what_the_worker_says_before_the_account_is_registered_is_kept() {
        let root = std::env::temp_dir().join(format!("blazefast-mcp-early-{}", std::process::id()));
        let mut app = App::headless(
            crate::paths::AppDirs::under(&root),
            crate::settings::Settings::default(),
        )
        .0;
        let id = app.account().id.clone();
        assert!(app.mcp.observe(&id, Event::AgentReady(true)).is_none());
        let heard = Event::AgentAccess(vec![(OPEN.to_owned(), READ)]);
        assert!(app.mcp.observe(&id, heard).is_none());
        app.sync_mcp();
        let state = app.mcp.shared.state();
        let entry = state.account(&id).unwrap();
        assert!(entry.ready);
        assert_eq!(entry.access(OPEN), READ);
    }

    #[test]
    fn a_hidden_app_wakes_when_a_waiting_request_expires() {
        let (mut app, _commands) = app();
        app.window_gone();
        let now = Instant::now();
        assert_eq!(app.next_headless_deadline(now), None);
        let account = app.account().id.clone();
        let made = now - (crate::mcp::pending::WAIT - Duration::from_secs(10));
        let id = app
            .mcp
            .shared
            .state()
            .pending
            .add_access(account, OPEN.into(), made)
            .unwrap();
        assert_eq!(
            app.next_headless_deadline(now),
            Some(Duration::from_secs(10))
        );
        app.mcp
            .shared
            .state()
            .pending
            .answer_access(&id, false, now);
        assert_eq!(app.next_headless_deadline(now), None);
    }

    #[test]
    fn the_app_lock_holds_every_agent_choice() {
        for action in [
            AgentAction::Review,
            AgentAction::Discard("x".into()),
            AgentAction::Send {
                id: "x".into(),
                always: true,
            },
        ] {
            assert!(!super::super::allowed_while_locked(&Action::Agent(action)));
        }
    }

    #[test]
    fn the_menu_names_chats_from_the_archive_and_sends_only_settled_slots() {
        let (mut app, mut commands) = app();
        let account = app.account().id.clone();
        let id = app
            .mcp
            .shared
            .state()
            .pending
            .add_reply(account, OPEN.into(), "ok".into(), None, Instant::now())
            .unwrap();
        app.sync_mcp();
        let view = app.agent_view();
        assert_eq!(view.replies[0].chat, "Ana");
        assert!(app.agent_tray_click("mcp-reply-0-send"));
        assert!(app.actions.is_empty(), "a fresh slot answered a click");
        assert!(commands.try_recv().is_err());
        assert_eq!(
            app.mcp.shared.state().pending.reply(&id).unwrap().status,
            ReplyStatus::Waiting
        );
    }
}
