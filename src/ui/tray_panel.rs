//! The menu-bar panel a left click on the macOS status item opens: the MCP
//! server's state, unread messages, the chats agents may read, and what
//! agents wait for, with the owner's answers.
//!
//! It has two hosts. While the window exists the panel is a child viewport
//! of it; while BlazeFast runs without one, the shell opens the panel as a
//! window of its own and goes back to the background when it closes. Either
//! way the same [`draw`] fills it, and every answer is an [`Action`] the app
//! applies exactly as it does one from the window.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Sense, Stroke, Vec2, pos2, vec2};

use super::agents::Health;
use super::widgets;
use crate::app::App;
use crate::i18n::{gettext, ngettext};
use crate::mcp::AgentAction;
use crate::model::{AccountId, Action};
use crate::theme::{self, Icon, Palette};

/// The panel's width in points.
pub const WIDTH: f32 = 368.0;
/// How long a card ignores clicks after it appeared or moved: the menu's
/// slots wait as long.
pub const SETTLE: Duration = crate::mcp::tray::SLOT_SETTLE;
/// How many of the chats agents may read the row shows before "+N".
pub const SHOWN: usize = 4;
/// A click on the item this soon after the panel closed itself is the click
/// that closed it (the panel lost its focus to it), not one to open it.
const REOPEN_GUARD: Duration = Duration::from_millis(350);
/// Space between the item and the panel.
const DROP: f32 = 6.0;
/// The panel keeps this far from the screen's edges.
const EDGE: f32 = 8.0;
const PAD: i8 = 16;
const SECTION_GAP: f32 = 16.0;
const AVATAR: f32 = 40.0;
const CARD_AVATAR: f32 = 34.0;
const RADIUS: u8 = 14;
/// The tallest one draft grows before it scrolls inside its bubble.
const DRAFT_HEIGHT: f32 = 168.0;
/// The tallest a panel without an item to hang from (a demo) grows: there
/// is no screen to measure.
const UNANCHORED_HEIGHT: f32 = 760.0;
/// The panel's height before its first frame measures it.
const FIRST_HEIGHT: f32 = 420.0;

/// The brand's ember, from `packaging/macos/icon-1024.svg`.
const EMBER: [Color32; 3] = [
    Color32::from_rgb(0xff, 0xcf, 0x5a),
    Color32::from_rgb(0xff, 0x8a, 0x1e),
    Color32::from_rgb(0xe2, 0x40, 0x1f),
];

/// Where the panel lives while it is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// A child viewport of the window.
    Child,
    /// A window of its own, while BlazeFast has none.
    Window,
}

#[derive(Clone, Copy, Debug)]
struct Opened {
    anchor: Option<fastframe_tray::Anchor>,
    host: Host,
    /// The panel has had the focus, so losing it closes the panel.
    focused: bool,
    /// The panel has drawn a frame.
    drawn: bool,
}

/// Whether the panel is open, and what it remembers while it is.
#[derive(Debug, Default)]
pub struct Panel {
    opened: Option<Opened>,
    closed_at: Option<Instant>,
    /// "See more" lists every chat agents may read.
    pub expanded: bool,
    settle: Settle,
    /// The height the last frame's contents took, in points.
    height: Option<f32>,
}

impl Panel {
    pub fn is_open(&self) -> bool {
        self.opened.is_some()
    }

    pub fn host(&self) -> Option<Host> {
        self.opened.map(|opened| opened.host)
    }

    /// A click on the status item: opens the panel, or closes it when it is
    /// open. Returns whether it is open now.
    pub fn toggle(
        &mut self,
        anchor: Option<fastframe_tray::Anchor>,
        host: Host,
        now: Instant,
    ) -> bool {
        if self.opened.is_some() {
            self.close(now);
            return false;
        }
        if self
            .closed_at
            .is_some_and(|closed| now.duration_since(closed) < REOPEN_GUARD)
        {
            return false;
        }
        self.open(anchor, host);
        true
    }

    pub fn open(&mut self, anchor: Option<fastframe_tray::Anchor>, host: Host) {
        self.opened = Some(Opened {
            anchor,
            host,
            focused: false,
            drawn: false,
        });
        self.expanded = false;
        self.settle.clear();
    }

    pub fn close(&mut self, now: Instant) {
        if self.opened.take().is_some() {
            self.closed_at = Some(now);
        }
        self.expanded = false;
        self.settle.clear();
    }

    /// Lets every card waiting now be answered at once, for the demo's
    /// screenshots, which show the cards as they look once readable.
    #[cfg(any(test, feature = "demo"))]
    pub fn settle_now(&mut self) {
        self.settle.settled = true;
    }

    /// Whether the panel waits for the window's first frame to appear in.
    pub fn needs_first_frame(&self) -> bool {
        self.opened
            .is_some_and(|opened| opened.host == Host::Child && !opened.drawn)
    }

    /// Whether the shell should open the panel's own window.
    pub fn wants_window(&self) -> bool {
        self.host() == Some(Host::Window)
    }

    /// Follows the panel's focus: once it has had it, losing it closes the
    /// panel, as a menu closes when the person clicks elsewhere. Returns
    /// whether it closed.
    pub fn follow_focus(&mut self, focused: Option<bool>, now: Instant) -> bool {
        let Some(opened) = &mut self.opened else {
            return false;
        };
        match focused {
            Some(true) => opened.focused = true,
            Some(false) if opened.focused => {
                self.close(now);
                return true;
            }
            _ => {}
        }
        false
    }

    /// The panel's size and, under the item, its place, in egui points at
    /// `zoom`.
    pub fn placement(&self, zoom: f32) -> (Option<egui::Pos2>, Vec2) {
        let anchor = self.opened.and_then(|opened| opened.anchor);
        place(anchor, self.height.unwrap_or(FIRST_HEIGHT), zoom)
    }

    /// Records the height the contents took; whether it changed.
    fn measured(&mut self, height: f32) -> bool {
        let height = height.ceil();
        let changed = self
            .height
            .is_none_or(|known| (known - height).abs() >= 1.0);
        self.height = Some(height);
        changed
    }
}

/// Where a panel `height` points tall goes under the item, kept on its
/// screen, and the size it may take there, in points at `zoom`. Without an
/// item (a demo), only the size.
pub fn place(
    anchor: Option<fastframe_tray::Anchor>,
    height: f32,
    zoom: f32,
) -> (Option<egui::Pos2>, Vec2) {
    let zoom = zoom.max(0.1);
    let width = WIDTH * zoom;
    let Some(anchor) = anchor else {
        return (None, vec2(WIDTH, height.min(UNANCHORED_HEIGHT)));
    };
    let item = anchor.item;
    let screen = anchor.screen;
    let (left, top) = (screen.x as f32, screen.y as f32);
    let (right, bottom) = (left + screen.width as f32, top + screen.height as f32);
    let centre = item.x as f32 + item.width as f32 / 2.0;
    let x = (centre - width / 2.0)
        .min(right - EDGE - width)
        .max(left + EDGE);
    let y = (item.y + item.height) as f32 + DROP;
    let y = y.max(top);
    let room = (bottom - EDGE - y).max(160.0);
    let height = (height * zoom).min(room);
    (Some(pos2(x / zoom, y / zoom)), vec2(WIDTH, height / zoom))
}

/// Each waiting card's arrival and place, so a card that just appeared or
/// just moved under the pointer ignores clicks meant for the one that was
/// there before.
#[derive(Debug, Default)]
pub struct Settle {
    seen: HashMap<String, (Instant, usize)>,
    /// A demo skips the wait.
    #[cfg(any(test, feature = "demo"))]
    settled: bool,
}

impl Settle {
    /// Notes the cards shown now, top to bottom.
    pub fn update<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>, now: Instant) {
        let mut shown = HashMap::new();
        for (place, id) in ids.into_iter().enumerate() {
            let since = match self.seen.get(id) {
                Some((since, at)) if *at == place => *since,
                _ => now,
            };
            shown.insert(id.to_owned(), (since, place));
        }
        self.seen = shown;
    }

    /// Whether the card has stayed where it is long enough to be answered.
    pub fn ready(&self, id: &str, now: Instant) -> bool {
        #[cfg(any(test, feature = "demo"))]
        if self.settled {
            return self.seen.contains_key(id);
        }
        self.seen
            .get(id)
            .is_some_and(|(since, _)| now.duration_since(*since) >= SETTLE)
    }

    /// How long until the next card may be answered.
    pub fn next_ready(&self, now: Instant) -> Option<Duration> {
        #[cfg(any(test, feature = "demo"))]
        if self.settled {
            return None;
        }
        self.seen
            .values()
            .map(|(since, _)| (*since + SETTLE).saturating_duration_since(now))
            .filter(|left| !left.is_zero())
            .min()
    }

    pub fn clear(&mut self) {
        self.seen.clear();
        #[cfg(any(test, feature = "demo"))]
        {
            self.settled = false;
        }
    }
}

/// A chat as the panel names and draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub account: AccountId,
    pub chat: String,
    pub name: String,
    /// A locked chat is named "Locked chat" and drawn without its picture.
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardKind {
    /// An agent asks to read the chat.
    Read,
    /// An agent's draft reply. `sendable` is false for a draft no approval
    /// could send, which the window's dialog explains.
    Reply { text: String, sendable: bool },
}

/// One thing waiting for the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: String,
    pub who: Person,
    pub created: Instant,
    pub kind: CardKind,
}

/// Unread messages and the chats they are in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    pub messages: u32,
    pub chats: u32,
    /// Counted across every account rather than the one on screen.
    pub everywhere: bool,
}

/// Everything the panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub health: Health,
    /// The app lock is on: the panel names no chat and shows no count.
    pub locked: bool,
    pub enabled: bool,
    pub unread: Unread,
    /// The chats agents may read on the account on screen.
    pub readable: Vec<Person>,
    /// That account's name, when there are several.
    pub readable_account: Option<String>,
    /// Oldest first.
    pub cards: Vec<Card>,
}

/// What the panel shows now, read from the app. Names come from the
/// archive, never from what an agent wrote.
pub fn model(app: &App) -> Model {
    let state_locked = app.mcp.shared.state().app_locked;
    let locked = app.app_lock.is_locked() || state_locked;
    let health = Health::of(app.settings.mcp.enabled, &app.mcp.status, locked);
    if locked {
        return Model {
            health,
            locked,
            enabled: app.settings.mcp.enabled,
            unread: Unread::default(),
            readable: Vec::new(),
            readable_account: None,
            cards: Vec::new(),
        };
    }
    let account = app.account().id.clone();
    let readable = super::agents::allowed_chats(app)
        .into_iter()
        .map(|(chat, name, _)| Person {
            account: account.clone(),
            chat,
            name,
            locked: false,
        })
        .collect();
    let mut cards: Vec<Card> = {
        let state = app.mcp.shared.state();
        let replies = state.pending.waiting_replies().map(|reply| {
            (
                reply.id.clone(),
                reply.account.clone(),
                reply.chat.clone(),
                reply.created,
                CardKind::Reply {
                    sendable: crate::mcp::text::refusal(&reply.text).is_none(),
                    text: reply.text.clone(),
                },
            )
        });
        let reads = state.pending.waiting_access().map(|request| {
            (
                request.id.clone(),
                request.account.clone(),
                request.chat.clone(),
                request.created,
                CardKind::Read,
            )
        });
        replies.chain(reads).collect::<Vec<_>>()
    }
    .into_iter()
    .map(|(id, account, chat, created, kind)| Card {
        id,
        who: person(app, account, chat),
        created,
        kind,
    })
    .collect();
    order(&mut cards);
    Model {
        health,
        locked,
        enabled: app.settings.mcp.enabled,
        unread: unread(app),
        readable,
        readable_account: app
            .has_several_accounts()
            .then(|| app.account().display_label(app.locale)),
        cards,
    }
}

fn person(app: &App, account: AccountId, chat: String) -> Person {
    let locked = app
        .accounts
        .iter()
        .find(|entry| entry.id == account)
        .and_then(|entry| entry.chats.iter().find(|row| row.id == chat))
        .is_some_and(|row| row.locked);
    let name = if locked {
        gettext(app.locale, "Locked chat").into_owned()
    } else {
        app.agent_chat_name(&account, &chat)
    };
    Person {
        account,
        chat,
        name,
        locked,
    }
}

/// Oldest first, so a card keeps its place as newer ones arrive below it; a
/// reply before a read request made at the same moment.
pub fn order(cards: &mut [Card]) {
    cards.sort_by(|a, b| {
        a.created
            .cmp(&b.created)
            .then_with(|| {
                matches!(b.kind, CardKind::Reply { .. })
                    .cmp(&matches!(a.kind, CardKind::Reply { .. }))
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Unread messages in the chats the badge counts: every account that is not
/// muted, leaving out archived, locked and muted chats, as
/// `Account::unread_chat_count` does.
fn unread(app: &App) -> Unread {
    let now = crate::util::now();
    let mut unread = Unread {
        everywhere: app.has_several_accounts(),
        ..Unread::default()
    };
    for account in app
        .accounts
        .iter()
        .filter(|account| account.settings.notifications)
    {
        for chat in account.chats.iter().filter(|chat| {
            !chat.archived && !chat.locked && !chat.muted(now) && chat.looks_unread()
        }) {
            unread.chats = unread.chats.saturating_add(1);
            unread.messages = unread.messages.saturating_add(chat.unread.max(1));
        }
    }
    unread
}

/// How many of `len` readable chats the row shows, and how many "+N" stands
/// for. Expanded, the list shows them all.
pub fn split(len: usize, expanded: bool) -> (usize, usize) {
    if expanded || len <= SHOWN {
        (len, 0)
    } else {
        (SHOWN - 1, len - (SHOWN - 1))
    }
}

/// The panel's id among the window's viewports.
pub fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("blazefast-tray-panel")
}

/// A borderless window that floats over others, without a taskbar button.
pub fn builder(
    position: Option<egui::Pos2>,
    size: Vec2,
    transparent: bool,
) -> egui::ViewportBuilder {
    let builder = egui::ViewportBuilder::default()
        .with_title("BlazeFast")
        .with_app_id("blazefast-panel")
        .with_inner_size(size)
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(transparent)
        .with_has_shadow(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(true);
    match position {
        Some(position) => builder.with_position(position),
        None => builder,
    }
}

/// Shows the panel as a child viewport of the window, while it is open
/// there. Called during the window's frame, before its actions apply.
pub fn host_child(app: &mut App, ctx: &egui::Context) {
    if app.tray_panel.host() != Some(Host::Child) {
        return;
    }
    let (position, size) = app.tray_panel.placement(ctx.zoom_factor());
    // An immediate viewport clears to transparent; only a window made with
    // alpha shows that, so an opaque one gets square corners in the
    // panel's own colour rather than black ones.
    let rounded = crate::backdrop::window_transparent();
    ctx.show_viewport_immediate(viewport_id(), builder(position, size, rounded), |ui, _| {
        frame(app, ui, rounded);
    });
}

/// Fills a viewport with the panel and follows its focus, Escape, and the
/// height its contents take.
pub fn frame(app: &mut App, ui: &mut egui::Ui, rounded: bool) {
    let now = Instant::now();
    let ctx = ui.ctx().clone();
    let focused = ui.input(|input| input.viewport().focused);
    if app.tray_panel.follow_focus(focused, now)
        || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.tray_panel.close(now);
        ctx.request_repaint();
        return;
    }
    if let Some(opened) = &mut app.tray_panel.opened {
        opened.drawn = true;
    }
    let palette = app.palette;
    let rect = ui.max_rect();
    let radius = if rounded { RADIUS } else { 0 };
    let outline = if palette.dark {
        theme::blend(palette.outline, Color32::WHITE, 0.08)
    } else {
        palette.outline
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), panel_fill(&palette));
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0, outline),
        egui::StrokeKind::Inside,
    );
    let natural = draw(app, ui, rect.shrink(f32::from(PAD)), now) + 2.0 * f32::from(PAD);
    if app.tray_panel.measured(natural) {
        let (position, size) = app.tray_panel.placement(ctx.zoom_factor());
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        // AppKit keeps a resized window's bottom edge where it was; the
        // panel hangs from its top.
        if let Some(position) = position {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
        }
        ctx.request_repaint();
    }
}

fn panel_fill(palette: &Palette) -> Color32 {
    if palette.dark {
        palette.panel
    } else {
        palette.window
    }
}

/// The panel's contents in `inner`: the header at the top and the footer at
/// the bottom stay put, and what lies between scrolls when the screen leaves
/// the panel less room than it needs. Returns the height the contents would
/// take unscrolled.
pub fn draw(app: &mut App, ui: &mut egui::Ui, inner: egui::Rect, now: Instant) -> f32 {
    let model = model(app);
    let spacing = vec2(8.0, 6.0);
    let header_height = ui
        .scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.spacing_mut().item_spacing = spacing;
            header(app, ui, &model);
        })
        .response
        .rect
        .height();
    let footer_height = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::bottom_up(Align::Min)),
            |ui| {
                ui.spacing_mut().item_spacing = spacing;
                footer(app, ui, model.locked);
            },
        )
        .response
        .rect
        .height();
    let body = egui::Rect::from_min_max(
        pos2(inner.left(), inner.top() + header_height + SECTION_GAP),
        pos2(
            inner.right(),
            (inner.bottom() - footer_height - SECTION_GAP)
                .max(inner.top() + header_height + SECTION_GAP),
        ),
    );
    let content = ui
        .scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("tray-panel-body")
                .max_height(body.height())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = spacing;
                    if model.locked {
                        locked_note(app, ui);
                    } else {
                        unread_section(app, ui, &model.unread);
                        ui.add_space(SECTION_GAP);
                        readable_section(app, ui, &model);
                        if !model.cards.is_empty() {
                            ui.add_space(SECTION_GAP);
                            cards_section(app, ui, &model.cards, now);
                        }
                    }
                })
                .content_size
                .y
        })
        .inner;
    header_height + SECTION_GAP + content + SECTION_GAP + footer_height
}

fn header(app: &App, ui: &mut egui::Ui, model: &Model) {
    let palette = app.palette;
    let locale = app.locale;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
        theme::mark(ui, rect.center(), 30.0);
        ui.add_space(2.0);
        theme::text(ui, "BlazeFast", theme::bold(16.0), palette.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (label, light) = match &model.health {
                Health::Off => (gettext(locale, "Off"), palette.dim),
                Health::Starting => (gettext(locale, "Starting…"), palette.warning),
                Health::Ready(_) => (gettext(locale, "Ready"), palette.accent),
                Health::Paused => (gettext(locale, "Paused while locked"), palette.warning),
                Health::Failed(_) => (gettext(locale, "Couldn't start"), palette.danger),
            };
            pill(ui, &palette, &label, light);
        });
    });
}

/// The server's state: a dot of its colour and a word, on a tint of it.
fn pill(ui: &mut egui::Ui, palette: &Palette, label: &str, light: Color32) {
    let font = theme::medium(12.0);
    let galley = theme::button_label(ui, label, font, palette.text);
    let dot = 7.0;
    let padding = vec2(10.0, 5.0);
    let size = vec2(
        padding.x * 2.0 + dot + 6.0 + galley.size().x,
        padding.y * 2.0 + galley.size().y,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    let painter = ui.painter();
    let base = if palette.dark {
        palette.surface
    } else {
        theme::blend(palette.window, palette.text, 0.06)
    };
    painter.rect_filled(rect, rect.height() / 2.0, theme::blend(base, light, 0.16));
    let centre = pos2(rect.left() + padding.x + dot / 2.0, rect.center().y);
    painter.circle_filled(centre, dot / 2.0, light);
    painter.galley(
        pos2(
            centre.x + dot / 2.0 + 6.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        palette.text,
    );
}

fn locked_note(app: &App, ui: &mut egui::Ui) {
    let palette = app.palette;
    card_frame(&palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.add_space(2.0);
            theme::icon(ui, Icon::Lock, 18.0, palette.secondary);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                theme::text(
                    ui,
                    gettext(app.locale, "BlazeFast is locked"),
                    theme::semibold(14.0),
                    palette.text,
                );
                theme::paragraph(
                    ui,
                    gettext(app.locale, "Unlock it to see chats and agents."),
                    theme::regular(12.5),
                    palette.secondary,
                );
            });
        });
    });
}

fn unread_section(app: &App, ui: &mut egui::Ui, unread: &Unread) {
    let palette = app.palette;
    let locale = app.locale;
    let ember = if palette.dark { EMBER[1] } else { EMBER[2] };
    ui.horizontal(|ui| {
        let number = if unread.messages > 9_999 {
            "9999+".to_owned()
        } else {
            unread.messages.to_string()
        };
        let color = if unread.messages == 0 {
            palette.dim
        } else {
            ember
        };
        ui.label(
            egui::RichText::new(number)
                .font(theme::tabular(fastframe_fonts::Weight::Bold, 38.0))
                .color(color),
        );
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.add_space(if unread.everywhere { 8.0 } else { 16.0 });
            let first = if unread.messages == 0 {
                gettext(locale, "All caught up").into_owned()
            } else {
                ngettext(
                    locale,
                    "unread in {} chat",
                    "unread in {} chats",
                    unread.chats,
                )
                .replace("{}", &unread.chats.to_string())
            };
            theme::text(ui, first, theme::semibold(14.0), palette.text);
            if unread.everywhere {
                theme::text(
                    ui,
                    gettext(locale, "Across all accounts"),
                    theme::regular(12.0),
                    palette.secondary,
                );
            }
        });
    });
}

fn heading(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    trailing: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::semibold(12.5), palette.secondary);
        ui.with_layout(Layout::right_to_left(Align::Center), trailing);
    });
}

fn readable_section(app: &mut App, ui: &mut egui::Ui, model: &Model) {
    let palette = app.palette;
    let locale = app.locale;
    let title = match &model.readable_account {
        Some(account) => gettext(locale, "Agents can read on {account}")
            .replace("{account}", &crate::mcp::text::menu_name(account)),
        None => gettext(locale, "Agents can read").into_owned(),
    };
    let len = model.readable.len();
    let expanded = app.tray_panel.expanded;
    heading(ui, &palette, &title, |ui| {
        if len > SHOWN || (expanded && len > 0) {
            let label = if expanded {
                gettext(locale, "Show less")
            } else {
                gettext(locale, "See more")
            };
            if theme::link(ui, label, theme::medium(12.5), palette.accent).clicked() {
                app.tray_panel.expanded = !expanded;
            }
        }
    });
    ui.add_space(2.0);
    if len == 0 {
        card_frame(&palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let note = if !model.enabled {
                gettext(locale, "The MCP server is off, so agents can read nothing.")
            } else if matches!(model.health, Health::Failed(_)) {
                gettext(
                    locale,
                    "The MCP server couldn't start. The AI agents page says why.",
                )
            } else {
                gettext(
                    locale,
                    "No chats yet. Agents can ask, or you can allow one.",
                )
            };
            theme::paragraph(ui, note, theme::regular(13.0), palette.secondary);
            ui.add_space(4.0);
            if theme::pill_button(ui, &palette, &gettext(locale, "Set up agents"), true).clicked() {
                open_agents_page(app);
            }
        });
        return;
    }
    if expanded {
        egui::ScrollArea::vertical()
            .id_salt("tray-panel-readable")
            .max_height(220.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for person in &model.readable {
                    ui.horizontal(|ui| {
                        avatar(app, ui, person, 28.0);
                        theme::text(ui, &person.name, theme::medium(13.5), palette.text);
                    });
                }
            });
        return;
    }
    let (shown, more) = split(len, false);
    let column = (ui.available_width() / SHOWN as f32).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for person in model.readable.iter().take(shown) {
            ui.allocate_ui_with_layout(
                vec2(column, AVATAR + 24.0),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.set_width(column);
                    avatar(app, ui, person, AVATAR);
                    ui.add_space(2.0);
                    let first = person
                        .name
                        .split_whitespace()
                        .next()
                        .unwrap_or(&person.name);
                    theme::text(ui, first, theme::regular(12.0), palette.text)
                        .on_hover_text(&person.name);
                },
            );
        }
        if more > 0 {
            ui.allocate_ui_with_layout(
                vec2(column, AVATAR + 24.0),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.set_width(column);
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::splat(AVATAR), Sense::click());
                    let fill = if response.hovered() {
                        theme::blend(raised(&palette), palette.text, 0.06)
                    } else {
                        raised(&palette)
                    };
                    ui.painter()
                        .circle_filled(rect.center(), AVATAR / 2.0, fill);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("+{more}"),
                        theme::semibold(14.0),
                        palette.text,
                    );
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.add_space(2.0);
                    theme::text(
                        ui,
                        gettext(locale, "more"),
                        theme::regular(12.0),
                        palette.secondary,
                    );
                    if response.clicked() {
                        app.tray_panel.expanded = true;
                    }
                },
            );
        }
    });
}

fn avatar(app: &mut App, ui: &mut egui::Ui, person: &Person, size: f32) {
    if person.locked {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), size / 2.0, app.palette.surface_active);
        theme::paint_icon(ui, Icon::Lock, rect, size * 0.45, app.palette.secondary);
        return;
    }
    let picture = app
        .accounts
        .iter_mut()
        .find(|entry| entry.id == person.account)
        .and_then(|entry| entry.avatar(&person.chat));
    widgets::avatar(
        ui,
        &app.palette,
        &person.name,
        &person.chat,
        size,
        picture.as_deref(),
    );
}

/// What stands out from the panel: cards, the "+N" disc.
fn raised(palette: &Palette) -> Color32 {
    if palette.dark {
        palette.surface
    } else {
        theme::blend(palette.window, palette.text, 0.05)
    }
}

fn card_frame(palette: &Palette) -> Frame {
    Frame::new()
        .fill(raised(palette))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(12))
}

fn cards_section(app: &mut App, ui: &mut egui::Ui, cards: &[Card], now: Instant) {
    let palette = app.palette;
    let locale = app.locale;
    app.tray_panel
        .settle
        .update(cards.iter().map(|card| card.id.as_str()), now);
    if let Some(wait) = app.tray_panel.settle.next_ready(now) {
        ui.ctx().request_repaint_after(wait);
    }
    let count = u32::try_from(cards.len()).unwrap_or(u32::MAX);
    let title = ngettext(locale, "{} waiting for you", "{} waiting for you", count)
        .replace("{}", &count.to_string());
    heading(ui, &palette, &title, |_| {});
    ui.add_space(2.0);
    for card in cards {
        card_view(app, ui, card, now);
        ui.add_space(8.0);
    }
}

fn card_view(app: &mut App, ui: &mut egui::Ui, card: &Card, now: Instant) {
    let palette = app.palette;
    let locale = app.locale;
    let ready = app.tray_panel.settle.ready(&card.id, now);
    card_frame(&palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            avatar(app, ui, &card.who, CARD_AVATAR);
            ui.vertical(|ui| {
                let name = crate::mcp::text::menu_name(&card.who.name);
                theme::text(ui, name, theme::semibold(14.0), palette.text);
                let what = match card.kind {
                    CardKind::Read => gettext(locale, "An agent wants to read this chat"),
                    CardKind::Reply { .. } => gettext(locale, "An agent wrote a reply"),
                };
                theme::text(ui, what, theme::regular(12.5), palette.secondary);
            });
        });
        ui.add_space(8.0);
        let id = card.id.clone();
        match &card.kind {
            CardKind::Read => {
                buttons(ui, ready, |ui| {
                    if theme::pill_button(ui, &palette, &gettext(locale, "Allow"), true).clicked() {
                        app.actions.push(Action::Agent(AgentAction::Answer {
                            id: id.clone(),
                            allow: true,
                        }));
                    }
                    if theme::pill_button(ui, &palette, &gettext(locale, "Deny"), false).clicked() {
                        app.actions.push(Action::Agent(AgentAction::Answer {
                            id: id.clone(),
                            allow: false,
                        }));
                    }
                });
            }
            CardKind::Reply { text, sendable } => {
                // A locked chat's draft waits for the window, behind its
                // folder, like the chat itself.
                let sendable = *sendable && !card.who.locked;
                if !card.who.locked {
                    bubble(ui, &palette, text, &card.id);
                    ui.add_space(8.0);
                }
                buttons(ui, ready, |ui| {
                    if sendable {
                        if theme::pill_button(ui, &palette, &gettext(locale, "Send"), true)
                            .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Send {
                                id: id.clone(),
                                always: false,
                            }));
                        }
                        if theme::pill_button(ui, &palette, &gettext(locale, "Always allow"), false)
                            .on_hover_text(gettext(
                                locale,
                                "Send, and let replies in this chat go out without asking",
                            ))
                            .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Send {
                                id: id.clone(),
                                always: true,
                            }));
                        }
                    } else if theme::pill_button(ui, &palette, &gettext(locale, "Review…"), true)
                        .clicked()
                    {
                        app.actions.push(Action::Agent(AgentAction::Review));
                        app.tray_panel.close(now);
                    }
                    if theme::pill_button(ui, &palette, &gettext(locale, "Discard"), false)
                        .clicked()
                    {
                        app.actions
                            .push(Action::Agent(AgentAction::Discard(id.clone())));
                    }
                });
            }
        }
    });
}

/// The card's answers, greyed out until it has settled.
fn buttons(ui: &mut egui::Ui, ready: bool, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_enabled_ui(ready, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            add(ui);
        });
    });
}

/// The draft as it would go out: an outgoing bubble on the right, its whole
/// text as written, scrolling when long.
fn bubble(ui: &mut egui::Ui, palette: &Palette, text: &str, id: &str) {
    let width = ui.available_width();
    let fill = palette.bubble_out;
    let ink = theme::readable_on(fill, palette.text, Color32::WHITE, 4.5);
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        Frame::new()
            .fill(fill)
            .corner_radius(CornerRadius {
                nw: 14,
                ne: 14,
                sw: 14,
                se: 4,
            })
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                let max = (width * 0.86 - 24.0).max(120.0);
                let galley = ui
                    .painter()
                    .layout(text.to_owned(), theme::regular(13.5), ink, max);
                let size = galley.size();
                ui.set_width(size.x.min(max));
                egui::ScrollArea::vertical()
                    .id_salt(("tray-panel-draft", id))
                    .max_height(DRAFT_HEIGHT)
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(text)
                                        .font(theme::regular(13.5))
                                        .color(ink),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                    });
            });
    });
}

fn footer(app: &mut App, ui: &mut egui::Ui, locked: bool) {
    let palette = app.palette;
    let locale = app.locale;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::ExternalLink),
            &gettext(locale, "Open BlazeFast"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ShowWindow);
            app.tray_panel.close(Instant::now());
        }
        if !locked
            && theme::soft_button(
                ui,
                &palette,
                Some(Icon::Sparkle),
                &gettext(locale, "AI agents"),
                false,
            )
            .clicked()
        {
            open_agents_page(app);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::LogOut),
                &gettext(locale, "Quit"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::Quit);
                app.tray_panel.close(Instant::now());
            }
        });
    });
    // Laid out from the bottom up: the line goes above the buttons.
    ui.add_space(10.0);
    let line = ui.min_rect();
    ui.painter().hline(
        line.x_range(),
        line.top(),
        Stroke::new(1.0, palette.outline),
    );
}

fn open_agents_page(app: &mut App) {
    app.actions.push(Action::ShowAgents(true));
    app.actions.push(Action::ShowWindow);
    app.tray_panel.close(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastframe_tray::{Anchor, Bounds};

    fn card(id: &str, created: Instant, reply: bool) -> Card {
        Card {
            id: id.into(),
            who: Person {
                account: AccountId("1".into()),
                chat: "1@s.whatsapp.net".into(),
                name: "Ana".into(),
                locked: false,
            },
            created,
            kind: if reply {
                CardKind::Reply {
                    text: "hi".into(),
                    sendable: true,
                }
            } else {
                CardKind::Read
            },
        }
    }

    /// The panel counts what the Dock badge counts, in messages.
    #[test]
    fn unread_counts_what_the_badge_counts() {
        use crate::model::Chat;
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let chat = |id: &str, unread: u32| {
            let mut chat = Chat::new(format!("{id}@s.whatsapp.net"), "Someone".into());
            chat.unread = unread;
            chat
        };
        let mut archived = chat("2", 5);
        archived.archived = true;
        let mut locked = chat("3", 4);
        locked.locked = true;
        let mut muted = chat("4", 3);
        muted.muted_until = Some(0);
        let mut marked = chat("5", 0);
        marked.marked_unread = true;
        app.chats = vec![chat("1", 7), archived, locked, muted, marked, chat("6", 0)];
        assert_eq!(
            unread(&app),
            Unread {
                messages: 7 + 1,
                chats: 2,
                everywhere: false,
            }
        );
        // A muted account counts for nothing, as on the badge.
        app.accounts[0].settings.notifications = false;
        assert_eq!(unread(&app), Unread::default());
    }

    #[test]
    fn the_row_shows_four_then_a_count_of_the_rest() {
        assert_eq!(split(0, false), (0, 0));
        assert_eq!(split(3, false), (3, 0));
        assert_eq!(split(SHOWN, false), (SHOWN, 0));
        // Five: three faces and "+2" fill the four places.
        assert_eq!(split(SHOWN + 1, false), (SHOWN - 1, 2));
        assert_eq!(split(12, false), (SHOWN - 1, 12 - (SHOWN - 1)));
        assert_eq!(split(12, true), (12, 0));
    }

    #[test]
    fn cards_come_oldest_first_and_a_reply_leads_a_tie() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        let mut cards = vec![
            card("c", later, true),
            card("b", start, false),
            card("a", start, true),
        ];
        order(&mut cards);
        let ids: Vec<_> = cards.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    #[test]
    fn a_new_card_waits_before_it_takes_clicks() {
        let start = Instant::now();
        let mut settle = Settle::default();
        settle.update(["a"], start);
        assert!(!settle.ready("a", start));
        assert_eq!(settle.next_ready(start), Some(SETTLE));
        assert!(settle.ready("a", start + SETTLE));
        assert!(!settle.ready("unknown", start + SETTLE));
        assert_eq!(settle.next_ready(start + SETTLE), None);
    }

    #[test]
    fn a_card_that_moves_up_under_the_pointer_waits_again() {
        let start = Instant::now();
        let later = start + SETTLE;
        let mut settle = Settle::default();
        settle.update(["a", "b"], start);
        assert!(settle.ready("b", later));
        // "a" was answered; "b" slides into its place.
        settle.update(["b"], later);
        assert!(!settle.ready("b", later), "b moved and must settle again");
        assert!(settle.ready("b", later + SETTLE));
        // A card arriving below leaves the one above alone.
        settle.update(["b", "c"], later + SETTLE);
        assert!(settle.ready("b", later + SETTLE));
        assert!(!settle.ready("c", later + SETTLE));
    }

    #[test]
    fn opening_again_starts_every_card_over() {
        let start = Instant::now();
        let mut panel = Panel::default();
        assert!(panel.toggle(None, Host::Child, start));
        panel.settle.update(["a"], start);
        assert!(panel.settle.ready("a", start + SETTLE));
        assert!(!panel.toggle(None, Host::Child, start + SETTLE));
        let again = start + SETTLE + REOPEN_GUARD;
        assert!(panel.toggle(None, Host::Child, again));
        panel.settle.update(["a"], again);
        assert!(!panel.settle.ready("a", again));
    }

    #[test]
    fn the_click_that_took_the_focus_does_not_reopen_the_panel() {
        let start = Instant::now();
        let mut panel = Panel::default();
        panel.open(None, Host::Window);
        assert!(!panel.follow_focus(Some(false), start), "never had focus");
        assert!(panel.is_open());
        assert!(!panel.follow_focus(Some(true), start));
        assert!(panel.follow_focus(Some(false), start));
        assert!(!panel.is_open());
        assert!(!panel.toggle(None, Host::Window, start + Duration::from_millis(100)));
        assert!(panel.toggle(None, Host::Window, start + REOPEN_GUARD));
        assert!(panel.wants_window());
    }

    fn anchor(item_x: i32) -> Anchor {
        Anchor {
            item: Bounds {
                x: item_x,
                y: 0,
                width: 30,
                height: 24,
            },
            screen: Bounds {
                x: 0,
                y: 24,
                width: 1512,
                height: 900,
            },
        }
    }

    #[test]
    fn the_panel_hangs_under_the_item_and_stays_on_its_screen() {
        let (position, size) = place(Some(anchor(700)), 400.0, 1.0);
        let position = position.unwrap();
        assert_eq!(position.x, 715.0 - WIDTH / 2.0);
        assert_eq!(position.y, 24.0 + DROP);
        assert_eq!(size, vec2(WIDTH, 400.0));
        // Near the right edge it moves left rather than off screen.
        let (position, _) = place(Some(anchor(1490)), 400.0, 1.0);
        assert_eq!(position.unwrap().x, 1512.0 - EDGE - WIDTH);
        // Near the left edge, right.
        let (position, _) = place(Some(anchor(0)), 400.0, 1.0);
        assert_eq!(position.unwrap().x, EDGE);
        // Never taller than the screen leaves.
        let (_, size) = place(Some(anchor(700)), 5000.0, 1.0);
        assert_eq!(size.y, 24.0 + 900.0 - EDGE - (24.0 + DROP));
    }

    #[test]
    fn zoom_scales_the_window_but_not_where_it_hangs() {
        let (position, size) = place(Some(anchor(700)), 400.0, 2.0);
        let position = position.unwrap();
        // egui multiplies both by the zoom again.
        assert_eq!(position.x * 2.0, 715.0 - WIDTH);
        assert_eq!(position.y * 2.0, 24.0 + DROP);
        assert_eq!(size, vec2(WIDTH, 400.0));
        assert_eq!(place(None, 300.0, 1.0), (None, vec2(WIDTH, 300.0)));
        assert_eq!(
            place(None, 5000.0, 1.0),
            (None, vec2(WIDTH, UNANCHORED_HEIGHT))
        );
    }
}
