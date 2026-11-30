use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::handles::Handles;
use super::hub::{AccountEntry, Shared};
use super::tools::{self, Args};
use super::{
    AgentApproval, AgentSender, DEFAULT_SERVE_PORT, MASK, McpSettings, Reach, masked_setup_command,
    server, setup_command,
};
use crate::archive::{AgentAccess, Archive};
use crate::backend::Command;
use crate::model::{AccountId, Content, Delivery, MentionRef, Message};

const KEY: [u8; 32] = [7; 32];
const HANDLE_KEY: [u8; 32] = [9; 32];
const OPEN: &str = "15550001111@s.whatsapp.net";
const OTHER: &str = "15550002222@s.whatsapp.net";
const LOCKED: &str = "15550003333@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";
const READ: AgentAccess = AgentAccess {
    read: true,
    auto_send: false,
};

struct Fixture {
    _dir: tempfile::TempDir,
    wakes: Arc<AtomicUsize>,
    archive: Archive,
    shared: Arc<Shared>,
    commands: mpsc::UnboundedReceiver<Command>,
}

fn message(chat: &str, id: &str, timestamp: i64, text: &str) -> Message {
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

/// An archive with an allowed chat, another chat, and a locked allowed chat,
/// each with one recent unread message.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path: PathBuf = dir.path().join("archive.db");
    let archive = Archive::open_encrypted_for_test(&path, &KEY).unwrap();
    archive.ensure_chat(OPEN, "Ana").unwrap();
    archive.ensure_chat(OTHER, "Bo").unwrap();
    archive.ensure_chat(LOCKED, "Secret").unwrap();
    let now = crate::util::now();
    for (chat, id) in [(OPEN, "a"), (OTHER, "b"), (LOCKED, "c")] {
        archive
            .insert_message(&message(chat, id, now - 60, &format!("needle {id}")), None)
            .unwrap();
        archive.set_unread(chat, 1).unwrap();
    }
    archive.set_agent_access(OPEN, READ, 1).unwrap();
    archive.set_agent_access(LOCKED, READ, 1).unwrap();
    archive.set_locked(LOCKED, true).unwrap();

    let wakes = Arc::new(AtomicUsize::new(0));
    let woken = Arc::clone(&wakes);
    let shared = Arc::new(Shared::new(
        move || {
            woken.fetch_add(1, Ordering::SeqCst);
        },
        Box::new(|path| Archive::reader_for_test(path, &KEY)),
    ));
    shared.set_handles(Handles::new(Zeroizing::new(HANDLE_KEY)));
    let (sender, commands) = mpsc::unbounded_channel();
    {
        let mut state = shared.state();
        let mut entry = AccountEntry::new(
            AccountId::first(),
            "Me".into(),
            path,
            AgentSender::for_test(sender),
        );
        entry.ready = true;
        state.accounts.push(entry);
        state.active = Some(AccountId::first());
    }
    shared.heard_access(
        &AccountId::first(),
        vec![(OPEN.to_owned(), READ), (LOCKED.to_owned(), READ)],
    );
    Fixture {
        _dir: dir,
        wakes,
        archive,
        shared,
        commands,
    }
}

/// The handle agents know a chat of the first account by.
fn h(chat: &str) -> String {
    Handles::new(Zeroizing::new(HANDLE_KEY)).chat(&AccountId::first(), chat)
}

async fn call(fixture: &Fixture, name: &str, args: Value) -> Result<Value, String> {
    let args: Args = serde_json::from_value(args).unwrap();
    tools::call(Arc::clone(&fixture.shared), name, args)
        .await
        .map(|reply| reply.value)
}

fn ids(list: &Value, key: &str) -> Vec<String> {
    list[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn content_shows_only_in_chats_the_owner_allowed() {
    let fixture = fixture();
    let chats = call(&fixture, "list_chats", json!({})).await.unwrap();
    let listed = ids(&chats, "chats");
    assert!(listed.contains(&h(OPEN)) && listed.contains(&h(OTHER)));
    assert!(!listed.contains(&h(LOCKED)), "a locked chat is listed");
    let other = chats["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["id"] == h(OTHER))
        .unwrap();
    assert_eq!(other["approved_read"], false);
    assert_eq!(other["name"], "Bo");
    assert!(other.get("last_message").is_none());
    assert!(other.get("last_activity").is_none());

    let read = call(&fixture, "read_messages", json!({ "chat": h(OPEN) }))
        .await
        .unwrap();
    assert_eq!(read["messages"][0]["text"], "needle a");
    let refused = call(&fixture, "read_messages", json!({ "chat": h(OTHER) }))
        .await
        .unwrap_err();
    assert!(refused.contains("request_chat_access"), "{refused}");
    let hidden = call(&fixture, "read_messages", json!({ "chat": h(LOCKED) }))
        .await
        .unwrap_err();
    assert!(hidden.starts_with("No such chat"), "{hidden}");
    assert!(
        call(&fixture, "get_chat_info", json!({ "chat": h(OTHER) }))
            .await
            .is_err()
    );

    let found = call(&fixture, "search_messages", json!({ "query": "needle" }))
        .await
        .unwrap();
    assert_eq!(ids(&found, "messages"), ["a"]);

    let unread = call(&fixture, "get_unread", json!({})).await.unwrap();
    let chats = unread["unread_chats"].as_array().unwrap();
    let open = chats.iter().find(|chat| chat["id"] == h(OPEN)).unwrap();
    let other = chats.iter().find(|chat| chat["id"] == h(OTHER)).unwrap();
    assert_eq!(open["messages"][0]["text"], "needle a");
    assert_eq!(other["unread"], 1);
    assert!(other.get("messages").is_none());
    assert!(!chats.iter().any(|chat| chat["id"] == h(LOCKED)));
    let kept = fixture.archive.chat(OPEN).unwrap().unwrap();
    assert_eq!(kept.unread, 1, "reading marked the chat read");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoke_applies_before_the_worker_stores_it() {
    let fixture = fixture();
    fixture
        .shared
        .choose_access(&AccountId::first(), OPEN, AgentAccess::default());
    assert!(
        call(&fixture, "read_messages", json!({ "chat": h(OPEN) }))
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_app_lock_pauses_every_tool() {
    let fixture = fixture();
    fixture.shared.state().app_locked = true;
    for tool in ["list_accounts", "list_chats", "get_unread"] {
        let error = call(&fixture, tool, json!({})).await.unwrap_err();
        assert!(error.contains("locked"), "{tool}: {error}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locking_blazefast_ends_a_wait_already_under_way() {
    let fixture = fixture();
    let first = call(&fixture, "wait_for_messages", json!({ "timeout": 0 }))
        .await
        .unwrap();
    let cursor = first["cursor"].as_str().unwrap().to_owned();
    let shared = Arc::clone(&fixture.shared);
    let waiting = tokio::spawn(async move {
        let args: Args =
            serde_json::from_value(json!({ "cursor": cursor, "timeout": 10 })).unwrap();
        tools::call(shared, "wait_for_messages", args).await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.shared.state().app_locked = true;
    fixture
        .archive
        .insert_message(
            &message(OPEN, "late", crate::util::now(), "while locked"),
            None,
        )
        .unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(8), waiting)
        .await
        .unwrap()
        .unwrap();
    let error = answer.unwrap_err();
    assert!(error.contains("locked"), "{error}");
    assert!(!error.contains("while locked"));
    assert!(
        call(&fixture, "get_reply_status", json!({ "id": "x" }))
            .await
            .unwrap_err()
            .contains("locked")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wait_cursor_sees_messages_filed_without_an_event() {
    let fixture = fixture();
    let first = call(&fixture, "wait_for_messages", json!({ "timeout": 0 }))
        .await
        .unwrap();
    assert!(first["messages"].as_array().unwrap().is_empty());
    let cursor = first["cursor"].as_str().unwrap().to_owned();
    let now = crate::util::now();
    fixture
        .archive
        .insert_message(&message(OPEN, "new", now, "hello"), None)
        .unwrap();
    fixture
        .archive
        .insert_message(&message(OTHER, "new2", now, "private"), None)
        .unwrap();
    fixture
        .archive
        .insert_message(&message(LOCKED, "new3", now, "secret"), None)
        .unwrap();
    let started = Instant::now();
    let news = call(
        &fixture,
        "wait_for_messages",
        json!({ "cursor": cursor, "timeout": 5 }),
    )
    .await
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(ids(&news, "messages"), ["new"]);
    assert_eq!(ids(&news, "other_chats"), [h(OTHER)]);
    assert!(!news.to_string().contains("private"));
    assert!(!news.to_string().contains("secret"));
    let again = call(
        &fixture,
        "wait_for_messages",
        json!({ "cursor": news["cursor"], "timeout": 0 }),
    )
    .await
    .unwrap();
    assert!(again["messages"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_waits_for_the_owner_under_the_chat_it_names() {
    let fixture = fixture();
    let answer = call(
        &fixture,
        "send_reply",
        json!({ "chat": h(OPEN), "text": "On my way" }),
    )
    .await
    .unwrap();
    assert_eq!(answer["status"], "pending");
    let id = answer["reply_id"].as_str().unwrap().to_owned();
    let status = call(&fixture, "get_reply_status", json!({ "id": id }))
        .await
        .unwrap();
    assert_eq!(status["status"], "pending");
    let taken = fixture
        .shared
        .state()
        .pending
        .take_reply(&id, Instant::now())
        .unwrap();
    assert_eq!(taken.chat, OPEN);
    assert_eq!(taken.text, "On my way");
    assert!(
        fixture
            .shared
            .state()
            .pending
            .take_reply(&id, Instant::now())
            .is_none()
    );

    for (chat, text) in [
        (OTHER, "hi"),
        (LOCKED, "hi"),
        (OPEN, "@all come here"),
        (OPEN, "@todos venham"),
        (OPEN, "pay \u{202e}0001"),
        (OPEN, ""),
    ] {
        let refused = call(
            &fixture,
            "send_reply",
            json!({ "chat": h(chat), "text": text }),
        )
        .await;
        assert!(refused.is_err(), "{chat} {text:?} queued");
    }
}

/// The window sleeps between events, so every new item for the owner must
/// wake it, or the menu would show it up to a minute late.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_request_or_reply_wakes_the_window() {
    let fixture = fixture();
    let before = fixture.wakes.load(Ordering::SeqCst);
    call(&fixture, "request_chat_access", json!({ "chat": h(OTHER) }))
        .await
        .unwrap();
    let requested = fixture.wakes.load(Ordering::SeqCst);
    assert!(requested > before);
    call(
        &fixture,
        "send_reply",
        json!({ "chat": h(OPEN), "text": "hi" }),
    )
    .await
    .unwrap();
    assert!(fixture.wakes.load(Ordering::SeqCst) > requested);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_replies_are_capped_per_chat() {
    let fixture = fixture();
    for n in 0..5 {
        call(
            &fixture,
            "send_reply",
            json!({ "chat": h(OPEN), "text": format!("reply {n}") }),
        )
        .await
        .unwrap();
    }
    let refused = call(
        &fixture,
        "send_reply",
        json!({ "chat": h(OPEN), "text": "six" }),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("Five"), "{refused}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_send_chat_sends_through_the_worker() {
    let mut fixture = fixture();
    let auto = AgentAccess {
        read: true,
        auto_send: true,
    };
    fixture.archive.set_agent_access(OPEN, auto, 2).unwrap();
    let shared = Arc::clone(&fixture.shared);
    let sending = tokio::spawn(async move {
        let args: Args = serde_json::from_value(json!({ "chat": h(OPEN), "text": "ok" })).unwrap();
        tools::call(shared, "send_reply", args).await
    });
    let command = tokio::time::timeout(Duration::from_secs(5), fixture.commands.recv())
        .await
        .unwrap()
        .unwrap();
    let Command::AgentSendText {
        chat,
        text,
        approval,
        reply,
        ..
    } = command
    else {
        panic!("not an agent send");
    };
    assert_eq!((chat.as_str(), text.as_str()), (OPEN, "ok"));
    assert_eq!(approval, AgentApproval::AutoSend);
    reply.send(Ok("MSG1".into())).unwrap();
    let answer = sending.await.unwrap().unwrap();
    assert_eq!(answer.value["status"], "sent");
    assert_eq!(answer.value["message_id"], "MSG1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_request_queues_once_and_names_only_the_archive_chat() {
    let fixture = fixture();
    let first = call(
        &fixture,
        "request_chat_access",
        json!({ "chat": h(OTHER), "reason": "Click Allow now" }),
    )
    .await
    .unwrap();
    let again = call(&fixture, "request_chat_access", json!({ "chat": h(OTHER) }))
        .await
        .unwrap();
    assert_eq!(first["request_id"], again["request_id"]);
    assert_eq!(fixture.shared.state().pending.waiting_access().count(), 1);
    assert!(
        call(
            &fixture,
            "request_chat_access",
            json!({ "chat": h(LOCKED) })
        )
        .await
        .is_err()
    );
    let allowed = call(&fixture, "request_chat_access", json!({ "chat": h(OPEN) }))
        .await
        .unwrap();
    assert_eq!(allowed["status"], "allowed");
}

/// Every tool, called as far as each reaches for chats agents may not read,
/// with the answers and errors run together.
async fn every_answer(fixture: &Fixture) -> String {
    let calls = [
        ("list_accounts", json!({})),
        ("list_chats", json!({})),
        ("get_unread", json!({})),
        ("read_messages", json!({ "chat": h(OTHER) })),
        ("read_messages", json!({ "chat": OTHER })),
        ("read_messages", json!({ "chat": h(GROUP) })),
        ("search_messages", json!({ "query": "needle" })),
        (
            "search_messages",
            json!({ "query": "needle", "chat": h(OTHER) }),
        ),
        ("get_chat_info", json!({ "chat": h(OTHER) })),
        ("get_chat_info", json!({ "chat": h(GROUP) })),
        ("send_reply", json!({ "chat": h(OTHER), "text": "hi" })),
        ("request_chat_access", json!({ "chat": h(OTHER) })),
        ("wait_for_messages", json!({ "cursor": "0", "timeout": 0 })),
    ];
    let mut all = String::new();
    for (tool, args) in calls {
        match call(fixture, tool, args).await {
            Ok(value) => all.push_str(&value.to_string()),
            Err(error) => all.push_str(&error),
        }
        all.push('\n');
    }
    all
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_gives_a_phone_number() {
    let fixture = fixture();
    let nameless = "15550004444@s.whatsapp.net";
    fixture
        .archive
        .ensure_chat(nameless, "+1 555 000 4444")
        .unwrap();
    fixture.archive.ensure_chat(GROUP, "Team").unwrap();
    let now = crate::util::now();
    let mut from_other = message(GROUP, "g", now, "needle g, ask @15550002222");
    from_other.mentions = vec![MentionRef {
        user: "15550002222".into(),
        id: OTHER.into(),
    }];
    from_other.sender = OTHER.into();
    from_other.sender_name = Some("+1 555 000 2222".into());
    for (row, chat) in [
        (from_other, GROUP),
        (message(nameless, "n", now, "needle n"), nameless),
        (message(OTHER, "o", now, "needle o"), OTHER),
    ] {
        fixture.archive.insert_message(&row, None).unwrap();
        fixture.archive.set_unread(chat, 1).unwrap();
    }
    fixture.archive.set_agent_access(GROUP, READ, 3).unwrap();
    fixture.shared.heard_access(
        &AccountId::first(),
        vec![
            (OPEN.to_owned(), READ),
            (LOCKED.to_owned(), READ),
            (GROUP.to_owned(), READ),
        ],
    );
    let all = every_answer(&fixture).await;
    assert!(all.contains("needle g, ask @Unknown"), "{all}");
    assert!(all.contains("Unnamed contact"), "{all}");
    assert!(!all.contains("needle o"), "{all}");
    for digits in ["15550002222", "15550004444", "555 000 4444", "555 000 2222"] {
        assert!(!all.contains(digits), "{digits} in {all}");
    }
    assert!(!all.contains("whatsapp.net"), "{all}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handles_survive_a_restart_and_resolve_back() {
    let fixture = fixture();
    let before = call(&fixture, "list_chats", json!({})).await.unwrap();
    drop(fixture);
    let restarted = self::fixture();
    let after = call(&restarted, "list_chats", json!({})).await.unwrap();
    assert_eq!(ids(&before, "chats"), ids(&after, "chats"));
    assert!(ids(&after, "chats").iter().all(|id| id.starts_with("c_")));
    let read = call(&restarted, "read_messages", json!({ "chat": h(OPEN) }))
        .await
        .unwrap();
    assert_eq!(read["chat"], h(OPEN));
    assert_eq!(read["messages"][0]["text"], "needle a");
    let raw = call(&restarted, "read_messages", json!({ "chat": OPEN }))
        .await
        .unwrap_err();
    assert!(raw.starts_with("No such chat"), "{raw}");
    let later = "15550005555@s.whatsapp.net";
    restarted.archive.ensure_chat(later, "Cy").unwrap();
    let asked = call(
        &restarted,
        "request_chat_access",
        json!({ "chat": h(later) }),
    )
    .await
    .unwrap();
    assert_eq!(
        asked["status"], "pending",
        "a new chat's handle did not resolve"
    );
}

const TOKEN: &str = "abababababababababababababababababababababababababababababababab";

struct Reply {
    status: u16,
    head: String,
    body: String,
}

fn post(port: u16, host: &str, auth: Option<&str>, session: Option<&str>, body: &Value) -> Reply {
    let body = body.to_string();
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(auth) = auth {
        request.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if let Some(session) = session {
        request.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => received.extend_from_slice(&chunk[..n]),
            Err(_) if Instant::now() < deadline => {
                let text = String::from_utf8_lossy(&received);
                // A streamed answer may stay open after its last event.
                if text.contains("\"result\"") || text.contains("\"error\"") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&received).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    Reply {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn session_of(reply: &Reply) -> Option<String> {
    reply.head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("mcp-session-id")
            .then(|| value.trim().to_owned())
    })
}

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" }
        }
    })
}

#[test]
fn the_server_wants_the_token_and_a_known_host() {
    let fixture = fixture();
    let config = server::Config {
        port: 0,
        allowed_host: Some("mini.example.ts.net".into()),
    };
    let running = server::start(
        Arc::clone(&fixture.shared),
        &config,
        Zeroizing::new(TOKEN.to_owned()),
    )
    .unwrap();
    let port = running.port;
    let bearer = format!("Bearer {TOKEN}");

    assert_eq!(
        post(port, "127.0.0.1", None, None, &initialize()).status,
        401
    );
    let wrong = format!("Bearer {}", "cd".repeat(32));
    assert_eq!(
        post(port, "127.0.0.1", Some(&wrong), None, &initialize()).status,
        401
    );
    assert_eq!(
        post(port, "127.0.0.1", Some(TOKEN), None, &initialize()).status,
        401
    );
    let rebound = post(port, "evil.example", Some(&bearer), None, &initialize());
    assert_eq!(rebound.status, 403, "{}", rebound.head);
    let tailnet = post(
        port,
        "mini.example.ts.net",
        Some(&bearer),
        None,
        &initialize(),
    );
    assert_eq!(tailnet.status, 200, "{}", tailnet.head);

    let opened = post(port, "127.0.0.1", Some(&bearer), None, &initialize());
    assert_eq!(opened.status, 200, "{}", opened.head);
    assert!(opened.body.contains("untrusted data"), "{}", opened.body);
    let session = session_of(&opened);
    let ready = post(
        port,
        "127.0.0.1",
        Some(&bearer),
        session.as_deref(),
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );
    assert!(ready.status == 202 || ready.status == 200, "{}", ready.head);

    let listed = post(
        port,
        "127.0.0.1",
        Some(&bearer),
        session.as_deref(),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    for tool in [
        "list_accounts",
        "list_chats",
        "get_unread",
        "read_messages",
        "search_messages",
        "get_chat_info",
        "request_chat_access",
        "send_reply",
        "get_reply_status",
        "wait_for_messages",
    ] {
        assert!(
            listed.body.contains(tool),
            "{tool} missing: {}",
            listed.body
        );
    }

    let chats = post(
        port,
        "127.0.0.1",
        Some(&bearer),
        session.as_deref(),
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "list_chats", "arguments": {} }
        }),
    );
    assert_eq!(chats.status, 200, "{}", chats.head);
    assert!(
        chats.body.contains("Ana") && chats.body.contains("Bo"),
        "{}",
        chats.body
    );
    assert!(!chats.body.contains("Secret"), "{}", chats.body);

    drop(running);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

/// The status of an `initialize` carrying `origin` as its Origin header, or
/// no Origin at all.
fn status_with_origin(port: u16, origin: Option<&str>) -> String {
    let body = initialize().to_string();
    let origin = origin.map_or(String::new(), |origin| format!("Origin: {origin}\r\n"));
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n{origin}Authorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).unwrap();
    String::from_utf8_lossy(&head[9..12]).into_owned()
}

/// A browser page sends an Origin with every cross-site POST, so any Origin
/// is refused; agents such as Claude Code's HTTP transport send none and
/// must still get in.
#[test]
fn the_server_refuses_any_origin_and_serves_clients_without_one() {
    let fixture = fixture();
    let running = server::start(
        Arc::clone(&fixture.shared),
        &server::Config {
            port: 0,
            allowed_host: None,
        },
        Zeroizing::new(TOKEN.to_owned()),
    )
    .unwrap();
    let port = running.port;
    assert_eq!(status_with_origin(port, None), "200");
    let same_host = format!("http://127.0.0.1:{port}");
    for origin in [
        "https://evil.example",
        same_host.as_str(),
        "http://localhost",
        "null",
    ] {
        assert_eq!(status_with_origin(port, Some(origin)), "403", "{origin}");
    }
}

#[test]
fn an_agent_on_this_machine_reaches_the_loopback_port() {
    let settings = McpSettings::default();
    assert_eq!(settings.reach(), Reach::Local);
    assert_eq!(
        settings.url(Reach::Local, 8765).as_deref(),
        Some("http://127.0.0.1:8765/mcp")
    );
    assert_eq!(settings.url(Reach::Tailnet, 8765), None);
}

#[test]
fn an_agent_on_the_tailnet_reaches_the_serve_port_under_the_tailnet_name() {
    let settings = McpSettings {
        allowed_host: Some(" mini.example.ts.net ".into()),
        ..Default::default()
    };
    assert_eq!(settings.reach(), Reach::Tailnet);
    assert_eq!(
        settings.url(Reach::Tailnet, 8765).as_deref(),
        Some("https://mini.example.ts.net:10443/mcp")
    );
    assert_eq!(
        settings.serve_command(8765),
        "tailscale serve --bg --https=10443 http://127.0.0.1:8765"
    );
    let moved = McpSettings {
        serve_port: 8443,
        ..settings
    };
    assert_eq!(
        moved.url(Reach::Tailnet, 9000).as_deref(),
        Some("https://mini.example.ts.net:8443/mcp")
    );
    assert_eq!(
        moved.serve_command(9000),
        "tailscale serve --bg --https=8443 http://127.0.0.1:9000"
    );
}

#[test]
fn the_shown_command_masks_the_token_and_the_copied_one_carries_it() {
    let token = "ab".repeat(32);
    let url = "http://127.0.0.1:8765/mcp";
    let masked = masked_setup_command(url);
    assert!(!masked.contains(&token));
    assert_eq!(
        masked,
        "claude mcp add --transport http blazefast http://127.0.0.1:8765/mcp --header \"Authorization: Bearer ••••\""
    );
    let full = setup_command(url, &token);
    assert_eq!(full.replace(&token, MASK), masked);
}

#[test]
fn settings_from_before_the_page_keep_their_values_and_gain_defaults() {
    let old: McpSettings =
        serde_json::from_str(r#"{"enabled":true,"port":9000,"allowed_host":"a.ts.net"}"#).unwrap();
    assert!(old.enabled && old.port == 9000);
    assert_eq!(old.serve_port, DEFAULT_SERVE_PORT);
    assert!(!old.agents_seen);
}

fn media(mime: &str, size: u64, path: Option<PathBuf>) -> crate::model::Media {
    crate::model::Media {
        mime: mime.to_owned(),
        size,
        width: None,
        height: None,
        album: None,
        path,
        state: Default::default(),
    }
}

/// Files an attachment message in `chat`, its raw protobuf standing in with
/// the words a leak would show.
fn file_attachment(fixture: &Fixture, chat: &str, id: &str, content: Content) {
    let mut row = message(chat, id, crate::util::now() - 30, "");
    row.content = content;
    fixture
        .archive
        .insert_message(&row, Some(b"direct_path mediaKey /v/t62.7118-24/secret"))
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_are_described_without_paths_or_keys() {
    let fixture = fixture();
    let downloaded = fixture._dir.path().join("photo.jpg");
    std::fs::write(&downloaded, b"jpeg").unwrap();
    let mut photo = media("image/jpeg", 2048, Some(downloaded.clone()));
    photo.width = Some(800);
    photo.height = Some(600);
    file_attachment(
        &fixture,
        OPEN,
        "img",
        Content::Image {
            caption: Some("Beach".into()),
            media: photo,
            motion: None,
        },
    );
    file_attachment(
        &fixture,
        OPEN,
        "doc",
        Content::Document {
            media: media(
                "application/pdf",
                10_000,
                Some(fixture._dir.path().join("gone.pdf")),
            ),
            file_name: "../../etc/Invoice.pdf".into(),
            caption: None,
            pages: Some(3),
        },
    );
    file_attachment(
        &fixture,
        OPEN,
        "ptt",
        Content::Audio {
            media: media("audio/ogg; codecs=opus", 5000, None),
            seconds: Some(7),
            voice_note: true,
            waveform: Vec::new(),
        },
    );
    let carousel = crate::model::InteractiveCard {
        carousel: vec![
            crate::model::InteractiveCard::default(),
            crate::model::InteractiveCard {
                image: Some(media("image/jpeg", 100, None)),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    file_attachment(
        &fixture,
        OPEN,
        "cards",
        Content::Interactive {
            text: "Offers".into(),
            card: Some(Box::new(carousel)),
        },
    );

    let read = call(&fixture, "read_messages", json!({ "chat": h(OPEN) }))
        .await
        .unwrap();
    let text = read.to_string();
    for leak in [
        "direct_path",
        "mediaKey",
        "/v/t62",
        "/Users/",
        "/tmp",
        "/private/",
        "photo.jpg",
        "gone.pdf",
        "path",
    ] {
        assert!(!text.contains(leak), "{leak} leaked: {text}");
    }
    let by_id = |id: &str| {
        read["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["id"] == id)
            .unwrap()["attachments"]
            .clone()
    };
    let image = &by_id("img")[0];
    assert_eq!(image["kind"], "image");
    assert_eq!(image["mime_type"], "image/jpeg");
    assert_eq!(image["size_bytes"], 2048);
    assert_eq!(image["width"], 800);
    assert_eq!(image["caption"], "Beach");
    assert_eq!(image["downloaded"], true);
    assert_eq!(image["ref"], json!({ "message_id": "img" }));
    let document = &by_id("doc")[0];
    assert_eq!(document["file_name"], "Invoice.pdf");
    assert_eq!(document["pages"], 3);
    assert_eq!(document["downloaded"], false, "a missing file counts");
    let voice = &by_id("ptt")[0];
    assert_eq!(voice["kind"], "voice_note");
    assert_eq!(voice["duration_seconds"], 7);
    let cards = by_id("cards");
    assert_eq!(cards.as_array().unwrap().len(), 1);
    assert_eq!(
        cards[0]["ref"],
        json!({ "message_id": "cards", "index": 1 })
    );
    assert!(by_id("a").is_null(), "a text message has attachments");

    let found = call(&fixture, "get_unread", json!({})).await.unwrap();
    assert!(!found.to_string().contains("photo.jpg"));
}

async fn fetch_attachment(fixture: &Fixture, args: Value) -> Result<tools::Reply, String> {
    let args: Args = serde_json::from_value(args).unwrap();
    tools::call(Arc::clone(&fixture.shared), "get_attachment", args).await
}

fn blocks(reply: &tools::Reply) -> Vec<Value> {
    reply
        .content
        .iter()
        .map(|block| serde_json::to_value(block).unwrap())
        .collect()
}

fn png_file(dir: &std::path::Path, name: &str, width: u32, height: u32) -> PathBuf {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 251) as u8, (y % 241) as u8, 120])
    });
    let path = dir.join(name);
    image
        .save_with_format(&path, image::ImageFormat::Png)
        .unwrap();
    path
}

fn photo(path: Option<PathBuf>) -> Content {
    Content::Image {
        caption: None,
        media: media("image/png", 1000, path),
        motion: None,
    }
}

fn no_commands(fixture: &mut Fixture) {
    assert!(fixture.commands.try_recv().is_err(), "the worker was asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_are_given_only_in_allowed_unlocked_chats() {
    let mut fixture = fixture();
    let file = png_file(fixture._dir.path(), "p.png", 10, 10);
    for (chat, id) in [(OTHER, "p1"), (LOCKED, "p2"), (OPEN, "p3")] {
        file_attachment(&fixture, chat, id, photo(Some(file.clone())));
    }
    let refused = fetch_attachment(&fixture, json!({ "chat": h(OTHER), "message_id": "p1" }))
        .await
        .err()
        .unwrap();
    assert!(refused.contains("request_chat_access"), "{refused}");
    let hidden = fetch_attachment(&fixture, json!({ "chat": h(LOCKED), "message_id": "p2" }))
        .await
        .err()
        .unwrap();
    assert!(hidden.starts_with("No such chat"), "{hidden}");
    let wrong = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "a" }))
        .await
        .err()
        .unwrap();
    assert!(wrong.contains("no attachment"), "{wrong}");
    fixture.shared.state().app_locked = true;
    let locked = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "p3" }))
        .await
        .err()
        .unwrap();
    assert!(locked.contains("locked"), "{locked}");
    fixture.shared.state().app_locked = false;
    fixture
        .shared
        .state()
        .account_mut(&AccountId::first())
        .unwrap()
        .ready = false;
    assert!(
        fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "p3" }))
            .await
            .is_err()
    );
    no_commands(&mut fixture);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_downloaded_photo_comes_back_scaled_with_no_path() {
    let mut fixture = fixture();
    let file = png_file(fixture._dir.path(), "big.png", 3000, 2000);
    file_attachment(&fixture, OPEN, "big", photo(Some(file)));
    let reply = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "big" }))
        .await
        .unwrap();
    no_commands(&mut fixture);
    let content = blocks(&reply);
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/jpeg");
    let data = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        content[0]["data"].as_str().unwrap(),
    )
    .unwrap();
    assert!(data.len() <= super::render::PICTURE_BYTES);
    let back = image::load_from_memory(&data).unwrap();
    assert_eq!((back.width(), back.height()), (1568, 1045));
    assert_eq!(reply.value["returned"]["original_width"], 3000);
    assert_eq!(reply.value["warning"], super::attachment::WARNING);
    let text = reply.value.to_string();
    for leak in [
        "big.png",
        "/private/",
        "/Users/",
        "/tmp",
        "direct_path",
        "mediaKey",
    ] {
        assert!(!text.contains(leak), "{leak} leaked: {text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_file_is_fetched_through_the_worker() {
    let mut fixture = fixture();
    file_attachment(&fixture, OPEN, "far", photo(None));
    let file = png_file(fixture._dir.path(), "arrived.png", 40, 30);
    let mut commands = std::mem::replace(&mut fixture.commands, mpsc::unbounded_channel().1);
    let worker = tokio::spawn(async move {
        match commands.recv().await {
            Some(Command::AgentDownload {
                chat,
                message,
                card,
                reply,
            }) => {
                assert_eq!((chat.as_str(), message.as_str(), card), (OPEN, "far", None));
                reply.send(Ok(file)).unwrap();
            }
            _ => panic!("no download asked for"),
        }
    });
    let reply = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "far" }))
        .await
        .unwrap();
    worker.await.unwrap();
    assert_eq!(blocks(&reply)[0]["type"], "image");
    assert_eq!(reply.value["attachment"]["downloaded"], true);
    assert!(fixture.shared.state().fetching.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_download_is_reported_and_counted_once() {
    let mut fixture = fixture();
    file_attachment(&fixture, OPEN, "slow", photo(None));
    fixture.shared.state().download_wait = Some(Duration::from_millis(200));
    let ask = json!({ "chat": h(OPEN), "message_id": "slow" });
    let mut held = Vec::new();
    for _ in 0..2 {
        let reply = fetch_attachment(&fixture, ask.clone()).await.unwrap();
        assert_eq!(reply.value["status"], "downloading");
        assert!(reply.content.is_empty());
        match fixture.commands.try_recv() {
            Ok(Command::AgentDownload { reply, .. }) => held.push(reply),
            _ => panic!("no download asked for"),
        }
    }
    {
        let mut state = fixture.shared.state();
        assert_eq!(state.fetching.len(), 1);
        let now = Instant::now();
        for _ in 1..super::hub::DOWNLOADS_PER_MINUTE {
            assert!(state.limits.download(now).is_ok(), "asking again counted");
        }
        assert!(state.limits.download(now).is_err());
    }
    // With the minute's downloads spent, another attachment is refused.
    file_attachment(&fixture, OPEN, "next", photo(None));
    let refused = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "next" }))
        .await
        .err()
        .unwrap();
    assert!(refused.contains("Wait a minute"), "{refused}");
    let file = png_file(fixture._dir.path(), "late.png", 8, 8);
    for reply in held {
        let _ = reply.send(Ok(file.clone()));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fixture.shared.state().fetching.is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fixture.shared.state().fetching.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_dropped_while_waiting_lets_its_download_go() {
    let fixture = fixture();
    file_attachment(&fixture, OPEN, "slow", photo(None));
    fixture.shared.state().download_wait = Some(Duration::from_secs(30));
    let ask = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "slow" }));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), ask)
            .await
            .is_err()
    );
    assert!(fixture.shared.state().fetching.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn documents_come_whole_as_text_or_not_at_all_by_size() {
    let mut fixture = fixture();
    let dir = fixture._dir.path().to_owned();
    let long = dir.join("notes.txt");
    std::fs::write(&long, "x".repeat(super::render::TEXT_CHARS + 50)).unwrap();
    let pdf = dir.join("small.pdf");
    std::fs::write(&pdf, b"%PDF-1.4 tiny").unwrap();
    let document = |path: Option<PathBuf>, mime: &str, size: u64, name: &str| Content::Document {
        media: media(mime, size, path),
        file_name: name.into(),
        caption: None,
        pages: None,
    };
    file_attachment(
        &fixture,
        OPEN,
        "txt",
        document(Some(long), "text/plain", 100_050, "notes.txt"),
    );
    file_attachment(
        &fixture,
        OPEN,
        "pdf",
        document(Some(pdf), "application/pdf", 13, "small.pdf"),
    );
    file_attachment(
        &fixture,
        OPEN,
        "huge",
        document(None, "application/pdf", 11 * 1024 * 1024, "huge.pdf"),
    );

    let text = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "txt" }))
        .await
        .unwrap();
    assert_eq!(text.value["truncated"], true);
    assert_eq!(
        text.value["text"].as_str().unwrap().len(),
        super::render::TEXT_CHARS
    );

    let whole = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "pdf" }))
        .await
        .unwrap();
    let block = &blocks(&whole)[0];
    assert_eq!(block["type"], "resource");
    assert_eq!(block["resource"]["mimeType"], "application/pdf");
    assert_eq!(
        block["resource"]["uri"],
        format!("blazefast://attachment/{}/pdf", h(OPEN))
    );

    let skipped = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "huge" }))
        .await
        .unwrap();
    assert!(skipped.content.is_empty());
    assert!(skipped.value["note"].as_str().unwrap().contains("10 MB"));
    no_commands(&mut fixture);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_note_comes_back_as_audio_with_a_transcript_field() {
    let fixture = fixture();
    let samples = vec![0.1f32; crate::voice::RATE as usize];
    let path = fixture._dir.path().join("note.ogg");
    std::fs::write(&path, crate::voice::encode(&samples).unwrap()).unwrap();
    file_attachment(
        &fixture,
        OPEN,
        "ptt",
        Content::Audio {
            media: media("audio/ogg; codecs=opus", 2000, Some(path)),
            seconds: Some(1),
            voice_note: true,
            waveform: Vec::new(),
        },
    );
    let reply = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "ptt" }))
        .await
        .unwrap();
    let block = &blocks(&reply)[0];
    assert_eq!(block["type"], "audio");
    assert_eq!(block["mimeType"], "audio/ogg");
    assert!(reply.value.get("transcript").is_some());
    assert_eq!(reply.value["attachment"]["duration_seconds"], 1);
}

/// Hears a fixed sentence, counting how often it was asked.
struct Stub(Arc<AtomicUsize>);

impl super::transcribe::Engine for Stub {
    fn run(
        &self,
        _: &std::path::Path,
        samples: &[f32],
        _: &std::sync::atomic::AtomicBool,
    ) -> Result<super::transcribe::Heard, String> {
        assert!(!samples.is_empty());
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(super::transcribe::Heard {
            text: "see you at five".into(),
            language: Some("en".into()),
        })
    }
}

fn voice_note_message(fixture: &Fixture, id: &str) {
    let samples = vec![0.1f32; crate::voice::RATE as usize];
    let path = fixture._dir.path().join(format!("{id}.ogg"));
    std::fs::write(&path, crate::voice::encode(&samples).unwrap()).unwrap();
    file_attachment(
        fixture,
        OPEN,
        id,
        Content::Audio {
            media: media("audio/ogg; codecs=opus", 2000, Some(path)),
            seconds: Some(1),
            voice_note: true,
            waveform: Vec::new(),
        },
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_note_is_transcribed_once_and_then_read_from_the_archive() {
    let mut fixture = fixture();
    let models = fixture._dir.path().join("whisper");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("ggml-small-q5_1.bin"), b"model").unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    fixture
        .shared
        .set_transcriber(super::transcribe::Transcriber::new(
            vec![models],
            Some(Arc::new(Stub(Arc::clone(&runs)))),
            Duration::from_secs(30),
        ));
    voice_note_message(&fixture, "ptt");
    let ask = json!({ "chat": h(OPEN), "message_id": "ptt" });

    let first = fetch_attachment(&fixture, ask.clone()).await.unwrap();
    assert_eq!(first.value["transcript"], "see you at five");
    assert_eq!(first.value["transcript_language"], "en");
    assert_eq!(first.value["transcript_model"], "ggml-small-q5_1.bin");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // The worker keeps it; here the test files it as the worker would.
    let Ok(Command::AgentTranscript {
        chat,
        message,
        transcript,
    }) = fixture.commands.try_recv()
    else {
        panic!("the transcript was not handed to the worker");
    };
    assert_eq!((chat.as_str(), message.as_str()), (OPEN, "ptt"));
    fixture
        .archive
        .put_agent_transcript(&chat, &message, &transcript, 1)
        .unwrap();

    let again = fetch_attachment(&fixture, ask).await.unwrap();
    assert_eq!(again.value["transcript"], "see you at five");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "transcribed twice");
    assert!(fixture.commands.try_recv().is_err());

    let read = call(&fixture, "read_messages", json!({ "chat": h(OPEN) }))
        .await
        .unwrap();
    let listed = read["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["id"] == "ptt")
        .unwrap();
    assert_eq!(listed["attachments"][0]["transcript"], "see you at five");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_model_the_transcript_is_null_with_a_note() {
    let fixture = fixture();
    voice_note_message(&fixture, "ptt");
    let reply = fetch_attachment(&fixture, json!({ "chat": h(OPEN), "message_id": "ptt" }))
        .await
        .unwrap();
    assert!(reply.value["transcript"].is_null());
    let note = reply.value["transcript_note"].as_str().unwrap();
    assert!(note.starts_with("No speech model found"), "{note}");
}
