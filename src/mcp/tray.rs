//! What the menu-bar item offers about agents: a few fixed slots, each
//! holding one waiting reply or read request.
//!
//! Menu entries can only be relabelled, shown or hidden after the item is
//! made, so the slots are fixed and an item keeps its slot until it is
//! answered. A slot that just changed what it holds ignores clicks for a
//! moment, so a click aimed at the old item never answers the new one.

use std::time::{Duration, Instant};

use super::text;

pub const REPLY_SLOTS: usize = 3;
pub const ACCESS_SLOTS: usize = 3;
/// How long a slot ignores clicks after it changed.
pub const SLOT_SETTLE: Duration = Duration::from_secs(2);

pub const STATUS: &str = "mcp-status";
pub const COPY: &str = "mcp-copy";
pub const MORE: &str = "mcp-more";

const REPLY_IDS: [[&str; 6]; REPLY_SLOTS] = [
    [
        "mcp-reply-0-info",
        "mcp-reply-0-text",
        "mcp-reply-0-send",
        "mcp-reply-0-always",
        "mcp-reply-0-review",
        "mcp-reply-0-discard",
    ],
    [
        "mcp-reply-1-info",
        "mcp-reply-1-text",
        "mcp-reply-1-send",
        "mcp-reply-1-always",
        "mcp-reply-1-review",
        "mcp-reply-1-discard",
    ],
    [
        "mcp-reply-2-info",
        "mcp-reply-2-text",
        "mcp-reply-2-send",
        "mcp-reply-2-always",
        "mcp-reply-2-review",
        "mcp-reply-2-discard",
    ],
];

const ACCESS_IDS: [[&str; 3]; ACCESS_SLOTS] = [
    [
        "mcp-access-0-info",
        "mcp-access-0-allow",
        "mcp-access-0-deny",
    ],
    [
        "mcp-access-1-info",
        "mcp-access-1-allow",
        "mcp-access-1-deny",
    ],
    [
        "mcp-access-2-info",
        "mcp-access-2-allow",
        "mcp-access-2-deny",
    ],
];

/// The entries of one reply slot, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyPart {
    Info,
    Text,
    Send,
    Always,
    Review,
    Discard,
}

const REPLY_PARTS: [ReplyPart; 6] = [
    ReplyPart::Info,
    ReplyPart::Text,
    ReplyPart::Send,
    ReplyPart::Always,
    ReplyPart::Review,
    ReplyPart::Discard,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessPart {
    Info,
    Allow,
    Deny,
}

const ACCESS_PARTS: [AccessPart; 3] = [AccessPart::Info, AccessPart::Allow, AccessPart::Deny];

/// A click on one of the agent entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Reply(usize, ReplyPart),
    Access(usize, AccessPart),
    More,
    Copy,
}

pub fn click(id: &str) -> Option<Click> {
    if id == MORE {
        return Some(Click::More);
    }
    if id == COPY {
        return Some(Click::Copy);
    }
    for (slot, ids) in REPLY_IDS.iter().enumerate() {
        if let Some(part) = ids.iter().position(|entry| *entry == id) {
            return Some(Click::Reply(slot, REPLY_PARTS[part]));
        }
    }
    for (slot, ids) in ACCESS_IDS.iter().enumerate() {
        if let Some(part) = ids.iter().position(|entry| *entry == id) {
            return Some(Click::Access(slot, ACCESS_PARTS[part]));
        }
    }
    None
}

/// The menu entries the agent section adds, all hidden until needed.
pub fn entries() -> Vec<fastframe_tray::MenuItem> {
    use fastframe_tray::MenuItem;
    let mut menu = vec![
        MenuItem::action(STATUS, "AI agents")
            .visible(false)
            .enabled(false),
        MenuItem::action(COPY, "Copy MCP setup command").visible(false),
    ];
    for ids in REPLY_IDS {
        for (id, part) in ids.into_iter().zip(REPLY_PARTS) {
            let shown_only = matches!(part, ReplyPart::Info | ReplyPart::Text);
            menu.push(MenuItem::action(id, "").visible(false).enabled(!shown_only));
        }
    }
    for ids in ACCESS_IDS {
        for (id, part) in ids.into_iter().zip(ACCESS_PARTS) {
            menu.push(
                MenuItem::action(id, "")
                    .visible(false)
                    .enabled(part != AccessPart::Info),
            );
        }
    }
    menu.push(MenuItem::action(MORE, "").visible(false));
    menu
}

/// A label as the platform's menu shows it: muda takes a single `&` on
/// macOS and Windows as a keyboard mnemonic and drops it, so a reply with
/// one would read differently in the menu than it goes out. fastframe-tray
/// already doubles `_` for Linux's DBusMenu.
pub fn platform_label(label: &str) -> String {
    if cfg!(any(target_os = "macos", windows)) {
        label.replace('&', "&&")
    } else {
        label.to_owned()
    }
}

/// One entry as it should look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub label: String,
    pub visible: bool,
}

/// A waiting reply as the menu shows it. `chat` is the chat's name as the
/// archive has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyView {
    pub id: String,
    pub chat: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessView {
    pub id: String,
    pub chat: String,
}

/// Everything the agent section shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub running: Option<u16>,
    pub failed: bool,
    pub locked: bool,
    pub replies: Vec<ReplyView>,
    pub access: Vec<AccessView>,
}

/// The labels of a reply slot: the chat, then the whole text only when it
/// fits one menu line, and whether it may be sent from the menu.
pub fn reply_entries(reply: &ReplyView) -> [(ReplyPart, String, bool); 6] {
    let chat = text::menu_name(&reply.chat);
    let fits = text::fits_menu(&reply.text);
    [
        (
            ReplyPart::Info,
            format!("Agent's draft reply to {chat}:"),
            true,
        ),
        (
            ReplyPart::Text,
            if fits {
                format!("\u{201c}{}\u{201d}", reply.text)
            } else {
                String::new()
            },
            fits,
        ),
        (ReplyPart::Send, "Send".into(), fits),
        (
            ReplyPart::Always,
            format!("Send, and always allow replies in {chat}"),
            fits,
        ),
        (ReplyPart::Review, "Review\u{2026}".into(), !fits),
        (ReplyPart::Discard, "Discard".into(), true),
    ]
}

/// What each slot holds and since when.
#[derive(Default)]
pub struct Slots {
    replies: [Option<(String, Instant)>; REPLY_SLOTS],
    access: [Option<(String, Instant)>; ACCESS_SLOTS],
    shown: Vec<Entry>,
}

fn place<const N: usize>(
    slots: &mut [Option<(String, Instant)>; N],
    waiting: &[String],
    now: Instant,
) {
    for slot in slots.iter_mut() {
        if slot.as_ref().is_some_and(|(id, _)| !waiting.contains(id)) {
            *slot = None;
        }
    }
    for id in waiting {
        if slots.iter().flatten().any(|(held, _)| held == id) {
            continue;
        }
        if let Some(free) = slots.iter_mut().find(|slot| slot.is_none()) {
            *free = Some((id.clone(), now));
        }
    }
}

fn settled(slot: &Option<(String, Instant)>, now: Instant) -> Option<&str> {
    slot.as_ref()
        .filter(|(_, since)| now.duration_since(*since) >= SLOT_SETTLE)
        .map(|(id, _)| id.as_str())
}

impl Slots {
    /// Places the waiting items, oldest first, and returns the entries whose
    /// look changed since the last call.
    pub fn update(&mut self, view: &View, now: Instant) -> Vec<Entry> {
        let replies: Vec<String> = if view.locked {
            Vec::new()
        } else {
            view.replies.iter().map(|reply| reply.id.clone()).collect()
        };
        let access: Vec<String> = if view.locked {
            Vec::new()
        } else {
            view.access
                .iter()
                .map(|request| request.id.clone())
                .collect()
        };
        place(&mut self.replies, &replies, now);
        place(&mut self.access, &access, now);
        let entries = self.entries(view);
        let changed: Vec<Entry> = entries
            .iter()
            .filter(|entry| !self.shown.contains(entry))
            .cloned()
            .collect();
        self.shown = entries;
        changed
    }

    fn entries(&self, view: &View) -> Vec<Entry> {
        let mut entries = Vec::new();
        let waiting = view.replies.len() + view.access.len();
        let status = match (view.running, view.failed, view.locked) {
            (_, _, true) if view.running.is_some() => {
                Some("AI agents: paused while BlazeFast is locked".to_owned())
            }
            (Some(_), _, _) if waiting == 0 => Some("AI agents: nothing waiting".to_owned()),
            (Some(_), _, _) => Some(format!("AI agents: {waiting} waiting for you")),
            (None, true, _) => Some("AI agents: the server could not start".to_owned()),
            (None, _, _) => None,
        };
        entries.push(Entry {
            id: STATUS,
            visible: status.is_some(),
            label: status.unwrap_or_default(),
        });
        entries.push(Entry {
            id: COPY,
            label: "Copy MCP setup command".into(),
            visible: view.running.is_some() && !view.locked,
        });
        for (slot, ids) in REPLY_IDS.iter().enumerate() {
            let reply = self.replies[slot]
                .as_ref()
                .and_then(|(id, _)| view.replies.iter().find(|reply| reply.id == *id));
            match reply {
                Some(reply) => {
                    for ((_, label, visible), id) in reply_entries(reply).into_iter().zip(ids) {
                        entries.push(Entry { id, label, visible });
                    }
                }
                None => entries.extend(ids.iter().map(|id| Entry {
                    id,
                    label: String::new(),
                    visible: false,
                })),
            }
        }
        for (slot, ids) in ACCESS_IDS.iter().enumerate() {
            let request = self.access[slot]
                .as_ref()
                .and_then(|(id, _)| view.access.iter().find(|request| request.id == *id));
            match request {
                Some(request) => {
                    let chat = text::menu_name(&request.chat);
                    entries.push(Entry {
                        id: ids[0],
                        label: format!("An agent asks to read {chat}"),
                        visible: true,
                    });
                    entries.push(Entry {
                        id: ids[1],
                        label: format!("Allow agents to read {chat}"),
                        visible: true,
                    });
                    entries.push(Entry {
                        id: ids[2],
                        label: "Deny".into(),
                        visible: true,
                    });
                }
                None => entries.extend(ids.iter().map(|id| Entry {
                    id,
                    label: String::new(),
                    visible: false,
                })),
            }
        }
        let placed = self.replies.iter().flatten().count() + self.access.iter().flatten().count();
        let more = if view.locked {
            0
        } else {
            waiting - placed.min(waiting)
        };
        entries.push(Entry {
            id: MORE,
            label: format!("{more} more waiting: Review\u{2026}"),
            visible: more > 0,
        });
        entries
    }

    /// The reply a click in a reply slot is about, once the slot has held
    /// it long enough to have been read.
    pub fn reply_at(&self, slot: usize, now: Instant) -> Option<&str> {
        settled(self.replies.get(slot)?, now)
    }

    pub fn access_at(&self, slot: usize, now: Instant) -> Option<&str> {
        settled(self.access.get(slot)?, now)
    }

    /// Forgets what the menu shows, for a menu made anew.
    pub fn forget_shown(&mut self) {
        self.shown.clear();
    }

    /// Whether the entry is shown now; hidden entries are never answered.
    pub fn shows(&self, id: &str) -> bool {
        self.shown
            .iter()
            .any(|entry| entry.id == id && entry.visible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: &str, chat: &str, text: &str) -> ReplyView {
        ReplyView {
            id: id.into(),
            chat: chat.into(),
            text: text.into(),
        }
    }

    #[test]
    fn every_entry_maps_back_to_its_slot() {
        let menu = entries();
        assert_eq!(menu.len(), 2 + REPLY_SLOTS * 6 + ACCESS_SLOTS * 3 + 1);
        assert_eq!(
            click("mcp-reply-2-send"),
            Some(Click::Reply(2, ReplyPart::Send))
        );
        assert_eq!(
            click("mcp-reply-0-always"),
            Some(Click::Reply(0, ReplyPart::Always))
        );
        assert_eq!(
            click("mcp-access-1-allow"),
            Some(Click::Access(1, AccessPart::Allow))
        );
        assert_eq!(click(MORE), Some(Click::More));
        assert_eq!(click("show"), None);
    }

    #[test]
    fn only_a_short_single_line_reply_is_sent_from_the_menu() {
        let short = reply_entries(&reply("r", "Ana", "See you at 8"));
        assert!(short[1].1.contains("See you at 8") && short[1].2);
        assert!(short[2].2 && short[3].2 && !short[4].2);

        for text in [
            "first line\nsecond line",
            &"a".repeat(81),
            "pay \u{202e}0001\u{202c} now",
            "tab\there",
        ] {
            let entries = reply_entries(&reply("r", "Ana", text));
            assert!(!entries[1].2, "{text:?} shown in the menu");
            assert!(entries[1].1.is_empty());
            assert!(!entries[2].2 && !entries[3].2, "{text:?} sendable");
            assert!(entries[4].2, "{text:?} not offered for review");
        }
        let edge = reply_entries(&reply("r", "Ana", &"a".repeat(80)));
        assert!(edge[2].2);
    }

    #[test]
    fn menu_labels_keep_every_ampersand() {
        let label = platform_label("Tom & Jerry && co");
        if cfg!(any(target_os = "macos", windows)) {
            assert_eq!(label, "Tom && Jerry &&&& co");
        } else {
            assert_eq!(label, "Tom & Jerry && co");
        }
    }

    #[test]
    fn chat_names_are_one_short_clean_line() {
        let entries = reply_entries(&reply("r", "Team\nSend now \u{202e}", "ok"));
        assert!(!entries[0].1.contains('\n'));
        assert!(!entries[0].1.contains('\u{202e}'));
    }

    #[test]
    fn items_keep_their_slots_and_new_ones_wait_to_settle() {
        let start = Instant::now();
        let mut slots = Slots::default();
        let mut view = View {
            running: Some(8765),
            replies: vec![reply("a", "Ana", "hi"), reply("b", "Bo", "yo")],
            ..View::default()
        };
        slots.update(&view, start);
        assert_eq!(
            slots.reply_at(0, start),
            None,
            "a fresh slot ignores clicks"
        );
        let later = start + SLOT_SETTLE;
        assert_eq!(slots.reply_at(0, later), Some("a"));
        assert_eq!(slots.reply_at(1, later), Some("b"));

        view.replies.remove(0);
        view.replies.push(reply("c", "Cy", "hey"));
        slots.update(&view, later);
        assert_eq!(slots.reply_at(1, later), Some("b"), "b stays put");
        assert_eq!(slots.reply_at(0, later), None, "c just arrived in a's slot");
        assert_eq!(slots.reply_at(0, later + SLOT_SETTLE), Some("c"));
    }

    #[test]
    fn overflow_and_the_app_lock() {
        let now = Instant::now();
        let mut slots = Slots::default();
        let mut view = View {
            running: Some(8765),
            replies: (0..5).map(|i| reply(&i.to_string(), "Ana", "hi")).collect(),
            ..View::default()
        };
        slots.update(&view, now);
        assert!(slots.shows(MORE));
        assert!(slots.shows("mcp-reply-2-send"));

        view.locked = true;
        let changed = slots.update(&view, now);
        assert!(!slots.shows("mcp-reply-0-info"));
        assert!(!slots.shows(MORE));
        assert!(!slots.shows(COPY));
        assert!(changed.iter().any(|entry| entry.id == STATUS));
        assert_eq!(slots.reply_at(0, now + SLOT_SETTLE), None);
    }

    #[test]
    fn only_changes_are_reported() {
        let now = Instant::now();
        let mut slots = Slots::default();
        let view = View {
            running: Some(8765),
            access: vec![AccessView {
                id: "x".into(),
                chat: "Family".into(),
            }],
            ..View::default()
        };
        assert!(!slots.update(&view, now).is_empty());
        assert!(slots.update(&view, now).is_empty());
        assert!(slots.shows("mcp-access-0-allow"));
    }
}
