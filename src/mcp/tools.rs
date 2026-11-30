//! What each MCP tool does, apart from the protocol.
//!
//! Every answer is checked against the archive at the moment of the call:
//! locked chats do not exist here, chats the owner has not allowed show no
//! content and no members, and nothing read here is reported to WhatsApp.
//! Chats and people are named by handles (`super::handles`), never by their
//! WhatsApp ids, which for a person are a phone number.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::handles::Handles;
use super::hub::{Notice, Shared};
use super::pending::{AccessStatus, Full, ReplyStatus};
use crate::archive::{AgentAccess, Archive};
use crate::model::{AccountId, Chat, ChatKind, Content, Message};

pub type Answer = Result<Value, String>;

/// A tool's answer: the JSON every tool gives, and the pictures, audio or
/// documents `get_attachment` adds after it.
#[derive(Debug)]
pub struct Reply {
    pub value: Value,
    pub content: Vec<rmcp::model::ContentBlock>,
}

impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        Self {
            value,
            content: Vec::new(),
        }
    }
}

/// How long an automatic send may take to be handed to WhatsApp.
const SEND_WAIT: Duration = Duration::from_secs(30);
/// What `wait_for_messages` counts as news: sent within this long. Rows
/// history fills in later carry older times.
const NEWS: i64 = 24 * 60 * 60;
const POLL: Duration = Duration::from_secs(3);
/// After a message arrives, how long the archive gets to commit its batch.
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Args {
    pub account: Option<String>,
    pub filter: Option<String>,
    pub limit: Option<usize>,
    pub include_archived: Option<bool>,
    pub limit_per_chat: Option<usize>,
    pub chat: Option<String>,
    pub before_cursor: Option<String>,
    pub query: Option<String>,
    pub reason: Option<String>,
    pub text: Option<String>,
    pub quote_message_id: Option<String>,
    pub id: Option<String>,
    pub cursor: Option<String>,
    pub timeout: Option<u64>,
    pub message_id: Option<String>,
    pub index: Option<usize>,
}

pub(super) const LOCKED: &str =
    "BlazeFast is locked. The owner has to unlock it before agents can use it.";

pub async fn call(shared: Arc<Shared>, name: &str, args: Args) -> Result<Reply, String> {
    {
        let mut state = shared.state();
        if state.app_locked {
            return Err(LOCKED.into());
        }
        if !state.limits.call(Instant::now()) {
            return Err("Too many tool calls. Wait a minute before calling again.".into());
        }
    }
    if name == "get_attachment" {
        return super::attachment::get_attachment(shared, args).await;
    }
    match name {
        "list_accounts" => list_accounts(&shared),
        "list_chats" => list_chats(shared, args).await,
        "get_unread" => get_unread(shared, args).await,
        "read_messages" => read_messages(shared, args).await,
        "search_messages" => search_messages(shared, args).await,
        "get_chat_info" => get_chat_info(shared, args).await,
        "request_chat_access" => request_chat_access(shared, args).await,
        "send_reply" => send_reply(shared, args).await,
        "get_reply_status" => get_reply_status(&shared, args),
        "wait_for_messages" => wait_for_messages(shared, args).await,
        _ => Err(format!("Unknown tool {name}")),
    }
    .map(Reply::from)
}

/// The account a call is about, once BlazeFast may answer for it.
pub(super) fn account(shared: &Shared, wanted: Option<&str>) -> Result<AccountId, String> {
    let state = shared.state();
    if state.app_locked {
        return Err(LOCKED.into());
    }
    let id = match wanted {
        Some(id) => AccountId(id.to_owned()),
        None => state
            .active
            .clone()
            .or_else(|| state.accounts.first().map(|entry| entry.id.clone()))
            .ok_or("No WhatsApp account is linked")?,
    };
    let entry = state
        .account(&id)
        .ok_or("No such account. list_accounts names them.")?;
    if !entry.ready {
        return Err("BlazeFast is still loading this account. Try again in a minute.".into());
    }
    Ok(id)
}

/// What a call reads through: the account's archive and the handles agents
/// know its chats and people by.
pub(super) struct Lens<'a> {
    pub(super) archive: &'a Archive,
    handles: &'a Handles,
    account: &'a AccountId,
}

impl Lens<'_> {
    pub(super) fn chat_handle(&self, chat: &str) -> String {
        self.handles.chat(self.account, chat)
    }

    fn person_handle(&self, person: &str) -> String {
        self.handles.person(self.account, person)
    }

    /// The chat a handle names. Anything else, a raw WhatsApp id included,
    /// names no chat, so an agent cannot ask after a phone number.
    pub(super) fn resolve(&self, handle: &str) -> Result<String, String> {
        self.handles
            .resolve_chat(self.account, handle, self.archive)
            .map_err(database)?
            .ok_or_else(|| "No such chat. list_chats gives chat handles.".to_owned())
    }

    /// A chat's name for agents: never a phone number.
    fn chat_name(&self, chat: &Chat) -> String {
        let named = |name: &str| {
            let name = name.trim();
            (!name.is_empty() && !crate::model::is_number_only(name)).then(|| name.to_owned())
        };
        if chat.kind == ChatKind::Direct
            && let Some(name) = self
                .archive
                .contact(&chat.id)
                .ok()
                .flatten()
                .and_then(|contact| contact.display_name().and_then(named))
        {
            return name;
        }
        named(&chat.name).unwrap_or_else(|| {
            match chat.kind {
                ChatKind::Direct => "Unnamed contact",
                ChatKind::Group => "Unnamed group",
                ChatKind::Broadcast => "Unnamed channel",
            }
            .to_owned()
        })
    }
}

/// Runs archive reads off the async threads, on the account's own
/// read-only connection.
pub(super) async fn read<T: Send + 'static>(
    shared: &Arc<Shared>,
    account: &AccountId,
    work: impl FnOnce(&Lens) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let shared = Arc::clone(shared);
    let account = account.clone();
    tokio::task::spawn_blocking(move || {
        let handles = shared
            .handles()
            .ok_or("The MCP server is still starting. Try again.")?;
        let reader = shared.reader(&account).map_err(|error| {
            log::warn!("MCP could not open an archive: {error:#}");
            "The archive could not be opened".to_owned()
        })?;
        let archive = reader.lock().unwrap_or_else(|p| p.into_inner());
        // A call already under way when BlazeFast was locked reads nothing more.
        if shared.state().app_locked {
            return Err(LOCKED.to_owned());
        }
        work(&Lens {
            archive: &archive,
            handles: &handles,
            account: &account,
        })
    })
    .await
    .map_err(|_| "The archive read failed".to_owned())?
}

pub(super) fn database(error: rusqlite::Error) -> String {
    log::warn!("MCP archive query failed: {error}");
    "The archive could not be read".into()
}

/// What the owner allows in each chat, capped by choices the worker has not
/// stored yet.
fn permissions(
    shared: &Shared,
    account: &AccountId,
    archive: &Archive,
) -> Result<HashMap<String, AgentAccess>, String> {
    let stored = archive.agent_accesses().map_err(database)?;
    let state = shared.state();
    let entry = state.account(account).ok_or("No such account")?;
    Ok(stored
        .into_iter()
        .map(|(chat, access)| {
            let access = entry.cap(&chat, access);
            (chat, access)
        })
        .filter(|(_, access)| access.read)
        .collect())
}

/// A chat an agent may read, or the error that says it may not. A locked
/// chat is reported as missing.
pub(super) fn readable(
    shared: &Shared,
    account: &AccountId,
    archive: &Archive,
    chat: &str,
) -> Result<(Chat, AgentAccess), String> {
    let row = visible(archive, chat)?;
    let stored = archive.agent_access(chat).map_err(database)?;
    let access = {
        let state = shared.state();
        let entry = state.account(account).ok_or("No such account")?;
        entry.cap(chat, stored)
    };
    if !access.read {
        return Err(
            "The owner has not allowed agents to read this chat. Call request_chat_access to ask."
                .into(),
        );
    }
    Ok((row, access))
}

/// A chat that is not locked, or "no such chat".
fn visible(archive: &Archive, chat: &str) -> Result<Chat, String> {
    match archive.chat(chat).map_err(database)? {
        Some(row) if !row.locked => Ok(row),
        _ => Err("No such chat. list_chats gives chat handles.".into()),
    }
}

fn kind(chat: &Chat) -> &'static str {
    if chat.is_channel() {
        "channel"
    } else {
        match chat.kind {
            ChatKind::Group => "group",
            ChatKind::Direct => "direct",
            ChatKind::Broadcast => "broadcast",
        }
    }
}

fn time(timestamp: i64) -> String {
    jiff::Timestamp::from_second(timestamp)
        .map(|stamp| stamp.to_string())
        .unwrap_or_else(|_| timestamp.to_string())
}

/// A message's words, or a line saying what it is for anything else.
pub fn message_text(content: &Content) -> String {
    match content {
        Content::Text { text, .. } | Content::Interactive { text, .. } => text.clone(),
        other => format!("[{}]", other.summary()),
    }
}

/// Senders' names, looked up once per call.
#[derive(Default)]
struct Names(HashMap<String, String>);

impl Names {
    fn of(&mut self, archive: &Archive, message: &Message) -> String {
        if message.from_me {
            return "You (the owner)".into();
        }
        self.member(archive, &message.sender, message.sender_name.as_deref())
    }

    /// A person's saved or profile name, never their number.
    fn member(&mut self, archive: &Archive, id: &str, pushed: Option<&str>) -> String {
        if let Some(name) = self.0.get(id) {
            return name.clone();
        }
        let named = |name: &str| {
            let name = name.trim();
            (!name.is_empty() && !crate::model::is_number_only(name)).then(|| name.to_owned())
        };
        let name = archive
            .contact(id)
            .ok()
            .flatten()
            .and_then(|contact| contact.display_name().and_then(named))
            .or_else(|| pushed.and_then(named))
            .unwrap_or_else(|| "Unknown".to_owned());
        self.0.insert(id.to_owned(), name.clone());
        name
    }
}

/// A message's words with each mention spelled as the person's name: the
/// body carries a mention as `@` and the person's number.
fn spoken(archive: &Archive, names: &mut Names, message: &Message) -> String {
    let named: Vec<(String, String)> = message
        .mentions
        .iter()
        .filter(|mention| !crate::mentions::is_everyone(mention))
        .map(|mention| {
            (
                mention.user.clone(),
                names.member(archive, &mention.id, None),
            )
        })
        .collect();
    crate::mentions::spell_out(&message_text(&message.content), &named)
}

fn message_json(lens: &Lens, names: &mut Names, message: &Message) -> Value {
    let mut value = json!({
        "id": message.id,
        "time": time(message.timestamp),
        "from": names.of(lens.archive, message),
        "from_me": message.from_me,
        "text": spoken(lens.archive, names, message),
    });
    if !message.from_me {
        value["sender"] = json!(lens.person_handle(&message.sender));
    }
    if let Some(quoted) = &message.quoted {
        value["reply_to"] = json!(quoted.id);
    }
    let attachments = super::media::describe_all(message, |message| {
        lens.archive
            .agent_transcript(&message.chat, &message.id)
            .ok()
            .flatten()
            .map(|kept| kept.text)
    });
    if !attachments.is_empty() {
        value["attachments"] = json!(attachments);
    }
    value
}

/// A chat as agents see it: a chat the owner has not allowed gives only its
/// name, kind and unread state.
fn chat_json(lens: &Lens, chat: &Chat, access: AgentAccess) -> Value {
    let mut value = json!({
        "id": lens.chat_handle(&chat.id),
        "name": lens.chat_name(chat),
        "kind": kind(chat),
        "unread": chat.unread,
        "marked_unread": chat.marked_unread,
        "approved_read": access.read,
        "auto_send": access.auto_send,
    });
    if access.read {
        value["last_activity"] = json!(time(chat.last_activity));
        if chat.archived {
            value["archived"] = json!(true);
        }
    }
    value
}

fn list_accounts(shared: &Shared) -> Answer {
    let state = shared.state();
    if state.app_locked {
        return Err(LOCKED.into());
    }
    let accounts: Vec<Value> = state
        .accounts
        .iter()
        .map(|entry| {
            json!({
                "id": entry.id.as_str(),
                "name": if crate::model::is_number_only(&entry.name) {
                    format!("Account {}", entry.id.as_str())
                } else {
                    entry.name.clone()
                },
                "active": state.active.as_ref() == Some(&entry.id),
                "ready": entry.ready,
            })
        })
        .collect();
    Ok(json!({ "accounts": accounts }))
}

async fn list_chats(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let filter = args.filter.unwrap_or_else(|| "all".into());
    if !matches!(filter.as_str(), "all" | "groups" | "direct" | "unread") {
        return Err("filter is one of all, groups, direct, unread".into());
    }
    let limit = args.limit.unwrap_or(50).clamp(1, 200);
    let archived = args.include_archived.unwrap_or(false);
    let reader = Arc::clone(&shared);
    let who = account.clone();
    read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let permissions = permissions(&reader, &who, archive)?;
        let chats = archive.chats().map_err(database)?;
        let mut names = Names::default();
        let listed: Vec<Value> = chats
            .iter()
            .filter(|chat| !chat.locked && !chat.never_messaged())
            .filter(|chat| chat.kind != ChatKind::Broadcast || chat.is_channel())
            .filter(|chat| archived || !chat.archived)
            .filter(|chat| match filter.as_str() {
                "groups" => chat.kind == ChatKind::Group,
                "direct" => chat.kind == ChatKind::Direct,
                "unread" => chat.looks_unread(),
                _ => true,
            })
            .take(limit)
            .map(|chat| {
                let access = permissions.get(&chat.id).copied().unwrap_or_default();
                let mut value = chat_json(lens, chat, access);
                // The stored preview has lost the mentions it would need to
                // spell out, so the newest message is read instead.
                if access.read
                    && chat.last.is_some()
                    && let Some(last) = archive
                        .messages(&chat.id, None, 1)
                        .map_err(database)?
                        .last()
                {
                    value["last_message"] = json!(spoken(archive, &mut names, last));
                }
                Ok(value)
            })
            .collect::<Result<_, String>>()?;
        Ok(json!({ "account": who.as_str(), "chats": listed }))
    })
    .await
}

async fn get_unread(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let per_chat = args.limit_per_chat.unwrap_or(20).clamp(1, 50);
    let reader = Arc::clone(&shared);
    let who = account.clone();
    read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let permissions = permissions(&reader, &who, archive)?;
        let mut names = Names::default();
        let mut listed = Vec::new();
        for chat in archive.chats().map_err(database)? {
            if chat.locked || !chat.looks_unread() {
                continue;
            }
            let access = permissions.get(&chat.id).copied().unwrap_or_default();
            let mut value = chat_json(lens, &chat, access);
            if access.read && chat.unread > 0 {
                let limit = per_chat.min(chat.unread as usize);
                let messages: Vec<Value> = archive
                    .agent_unread(&chat.id, limit)
                    .map_err(database)?
                    .iter()
                    .map(|message| message_json(lens, &mut names, message))
                    .collect();
                value["messages"] = json!(messages);
            }
            listed.push(value);
        }
        Ok(json!({ "account": who.as_str(), "unread_chats": listed }))
    })
    .await
}

pub(super) fn required(value: Option<String>, name: &str) -> Result<String, String> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

async fn read_messages(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let chat = required(args.chat, "chat")?;
    let limit = args.limit.unwrap_or(30).clamp(1, 100);
    let before = match args.before_cursor.as_deref() {
        Some(cursor) => Some(
            cursor
                .split_once(':')
                .and_then(|(time, id)| Some((time.parse::<i64>().ok()?, id.to_owned())))
                .ok_or("before_cursor is not one this server gave")?,
        ),
        None => None,
    };
    let reader = Arc::clone(&shared);
    let who = account.clone();
    read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let chat = lens.resolve(&chat)?;
        let (row, _) = readable(&reader, &who, archive, &chat)?;
        let messages = archive
            .messages(
                &chat,
                before.as_ref().map(|(time, id)| (*time, id.as_str())),
                limit,
            )
            .map_err(database)?;
        let mut names = Names::default();
        let older = (messages.len() == limit)
            .then(|| messages.first())
            .flatten()
            .map(|oldest| format!("{}:{}", oldest.timestamp, oldest.id));
        let listed: Vec<Value> = messages
            .iter()
            .map(|message| message_json(lens, &mut names, message))
            .collect();
        Ok(json!({
            "chat": lens.chat_handle(&row.id),
            "name": lens.chat_name(&row),
            "messages": listed,
            "before_cursor": older,
        }))
    })
    .await
}

async fn search_messages(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let query = required(args.query, "query")?;
    let limit = args.limit.unwrap_or(20).clamp(1, 50);
    let reader = Arc::clone(&shared);
    let who = account.clone();
    read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let only = match &args.chat {
            Some(handle) => {
                let chat = lens.resolve(handle)?;
                readable(&reader, &who, archive, &chat)?;
                Some(chat)
            }
            None => None,
        };
        let permissions = permissions(&reader, &who, archive)?;
        let mut names = Names::default();
        let mut chat_names: HashMap<String, String> = HashMap::new();
        let mut hits = Vec::new();
        for message in archive
            .agent_search(&query, only.as_deref(), limit)
            .map_err(database)?
        {
            if !permissions.contains_key(&message.chat) {
                continue;
            }
            let name = match chat_names.get(&message.chat) {
                Some(name) => name.clone(),
                None => {
                    let name = lens.chat_name(&visible(archive, &message.chat)?);
                    chat_names.insert(message.chat.clone(), name.clone());
                    name
                }
            };
            let mut value = message_json(lens, &mut names, &message);
            value["chat"] = json!(lens.chat_handle(&message.chat));
            value["chat_name"] = json!(name);
            hits.push(value);
        }
        Ok(json!({ "messages": hits }))
    })
    .await
}

async fn get_chat_info(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let chat = required(args.chat, "chat")?;
    let reader = Arc::clone(&shared);
    let who = account.clone();
    read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let chat = lens.resolve(&chat)?;
        let (row, access) = readable(&reader, &who, archive, &chat)?;
        let mut names = Names::default();
        let members: Vec<Value> = row
            .participants
            .iter()
            .map(|member| {
                json!({
                    "id": lens.person_handle(member),
                    "name": names.member(archive, member, None),
                    "admin": row.is_group_admin(member),
                })
            })
            .collect();
        let mut value = chat_json(lens, &row, access);
        value["description"] = json!(row.group_description);
        value["members"] = json!(members);
        value["can_send"] = json!(row.can_send());
        Ok(value)
    })
    .await
}

async fn request_chat_access(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let chat = required(args.chat, "chat")?;
    // The reason is never shown to the owner: the menu names only the chat,
    // as the archive has it.
    let _ = args.reason;
    let row = read(&shared, &account, move |lens| {
        let chat = lens.resolve(&chat)?;
        visible(lens.archive, &chat)
    })
    .await?;
    let mut state = shared.state();
    let allowed = state
        .account(&account)
        .is_some_and(|entry| entry.access(&row.id).read);
    if allowed {
        return Ok(json!({ "status": "allowed" }));
    }
    if !state.limits.send(Instant::now()) {
        return Err("Too many requests. Wait a minute.".into());
    }
    let id = state
        .pending
        .add_access(account, row.id, Instant::now())
        .map_err(|_| "Too many requests are waiting for the owner.".to_owned())?;
    state.generation += 1;
    drop(state);
    shared.wake();
    Ok(json!({
        "status": "pending",
        "request_id": id,
        "note": "The owner answers in BlazeFast's menu. Check with get_reply_status.",
    }))
}

async fn send_reply(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let chat = required(args.chat, "chat")?;
    let text = args.text.unwrap_or_default();
    if let Some(reason) = super::text::refusal(&text) {
        return Err(format!("Not sent: {reason}."));
    }
    let quoting = args.quote_message_id.filter(|id| !id.is_empty());
    let reader = Arc::clone(&shared);
    let who = account.clone();
    let quoted = quoting.clone();
    let (row, access) = read(&shared, &account, move |lens| {
        let archive = lens.archive;
        let chat = lens.resolve(&chat)?;
        let (row, access) = readable(&reader, &who, archive, &chat)?;
        if !row.can_send() {
            return Err("This chat is read-only.".to_owned());
        }
        if let Some(id) = &quoted
            && archive.message(&row.id, id).map_err(database)?.is_none()
        {
            return Err(format!("No message {id} in this chat"));
        }
        Ok((row, access))
    })
    .await?;
    let sender = {
        let mut state = shared.state();
        if !state.limits.send(Instant::now()) {
            return Err("Too many replies. Wait a minute.".into());
        }
        if !access.auto_send {
            let id = state
                .pending
                .add_reply(account, row.id, text, quoting, Instant::now())
                .map_err(|full| match full {
                    Full::Chat => "Five replies already wait for the owner in this chat.",
                    Full::Everywhere => "Too many replies already wait for the owner.",
                })?;
            state.generation += 1;
            drop(state);
            shared.wake();
            return Ok(json!({
                "status": "pending",
                "reply_id": id,
                "note": "The owner reviews it in BlazeFast. Check with get_reply_status.",
            }));
        }
        state
            .account(&account)
            .ok_or("No such account")?
            .sender
            .clone()
    };
    match tokio::time::timeout(SEND_WAIT, sender.send_auto(row.id, text, quoting)).await {
        Ok(Ok(Ok(id))) => Ok(json!({ "status": "sent", "message_id": id })),
        Ok(Ok(Err(refusal))) => Err(format!("Not sent: {refusal}.")),
        Ok(Err(_)) | Err(_) => Err("Not sent: the account did not answer.".into()),
    }
}

fn get_reply_status(shared: &Shared, args: Args) -> Answer {
    let id = required(args.id, "id")?;
    let mut state = shared.state();
    if state.pending.expire(Instant::now()) {
        state.generation += 1;
    }
    if let Some(reply) = state.pending.reply(&id) {
        return Ok(match &reply.status {
            ReplyStatus::Waiting => json!({ "status": "pending" }),
            ReplyStatus::Sending => json!({ "status": "sending" }),
            ReplyStatus::Sent(message) => json!({ "status": "sent", "message_id": message }),
            ReplyStatus::Discarded => json!({ "status": "discarded" }),
            ReplyStatus::Expired => json!({ "status": "expired" }),
            ReplyStatus::Failed(reason) => json!({ "status": "failed", "reason": reason }),
        });
    }
    if let Some(request) = state.pending.access(&id) {
        return Ok(json!({ "status": match request.status {
            AccessStatus::Waiting => "pending",
            AccessStatus::Allowed => "allowed",
            AccessStatus::Denied => "denied",
            AccessStatus::Expired => "expired",
        }}));
    }
    Err("No such reply or request. Answered ones are forgotten after two hours.".into())
}

/// New messages after `after`, up to the newest row, and the chats outside
/// agent access that received some, with the cursor to wait from next.
fn news(
    shared: &Shared,
    account: &AccountId,
    lens: &Lens,
    after: i64,
) -> Result<(i64, Vec<Value>, Vec<Value>), String> {
    let archive = lens.archive;
    const LIMIT: usize = 100;
    let since = crate::util::now() - NEWS;
    let mut upto = archive.agent_cursor().map_err(database)?;
    let permissions = permissions(shared, account, archive)?;
    let rows = archive
        .agent_new_messages(after, upto, since, LIMIT)
        .map_err(database)?;
    if rows.len() == LIMIT
        && let Some((last, _)) = rows.last()
    {
        upto = *last;
    }
    let mut names = Names::default();
    let mut chat_names: HashMap<String, String> = HashMap::new();
    let mut messages = Vec::new();
    for (_, message) in rows {
        if !permissions.contains_key(&message.chat) {
            continue;
        }
        let name = match chat_names.get(&message.chat) {
            Some(name) => name.clone(),
            None => {
                let Ok(chat) = visible(archive, &message.chat) else {
                    continue;
                };
                let name = lens.chat_name(&chat);
                chat_names.insert(message.chat.clone(), name.clone());
                name
            }
        };
        let mut value = message_json(lens, &mut names, &message);
        value["chat"] = json!(lens.chat_handle(&message.chat));
        value["chat_name"] = json!(name);
        messages.push(value);
    }
    let mut others = Vec::new();
    for chat in archive
        .agent_new_elsewhere(after, upto, since)
        .map_err(database)?
    {
        if let Ok(row) = visible(archive, &chat) {
            others.push(json!({
                "id": lens.chat_handle(&row.id),
                "name": lens.chat_name(&row),
                "kind": kind(&row),
                "unread": row.unread,
                "marked_unread": row.marked_unread,
            }));
        }
    }
    Ok((upto, messages, others))
}

async fn wait_for_messages(shared: Arc<Shared>, args: Args) -> Answer {
    let account = account(&shared, args.account.as_deref())?;
    let timeout = Duration::from_secs(args.timeout.unwrap_or(30).min(60));
    let deadline = tokio::time::Instant::now() + timeout;
    let mut notices = shared.subscribe();
    let mut after = match args.cursor.as_deref() {
        Some(cursor) => Some(
            cursor
                .parse::<i64>()
                .map_err(|_| "cursor is not one this server gave")?,
        ),
        None => None,
    };
    loop {
        let reader = Arc::clone(&shared);
        let who = account.clone();
        let start = after;
        let (upto, messages, others) = read(&shared, &account, move |lens| {
            let after = match start {
                Some(after) => after,
                None => lens.archive.agent_cursor().map_err(database)?,
            };
            news(&reader, &who, lens, after)
        })
        .await?;
        if after.is_none() {
            after = Some(upto);
        }
        let now = tokio::time::Instant::now();
        if !messages.is_empty() || !others.is_empty() || now >= deadline {
            return Ok(json!({
                "cursor": upto.to_string(),
                "messages": messages,
                "other_chats": others,
                "note": "Pass cursor to the next wait_for_messages call.",
            }));
        }
        if shared.state().app_locked {
            return Err("BlazeFast was locked.".into());
        }
        let pause = POLL.min(deadline - now);
        tokio::select! {
            notice = notices.recv() => {
                if matches!(notice, Ok(Notice { account: ref from, .. }) if *from == account) {
                    tokio::time::sleep(SETTLE).await;
                }
            }
            _ = tokio::time::sleep(pause) => {}
        }
    }
}
