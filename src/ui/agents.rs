//! The AI agents page, in the list column: whether the MCP server runs, how
//! to connect an agent to it, what waits for the owner's answer, and which
//! chats agents may read. Every choice here is the owner's; nothing an agent
//! sends reaches these controls.

use std::borrow::Cow;

use egui::{Align, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, Vec2, pos2, vec2};

use crate::app::App;
use crate::archive::AgentAccess;
use crate::i18n::gettext;
use crate::mcp::{AgentAction, Reach, Status};
use crate::model::Action;
use crate::theme::{self, Icon, Palette};

use super::widgets;

/// The prompts step 3 offers to copy.
pub fn prompts(locale: crate::i18n::Locale) -> [Cow<'static, str>; 3] {
    [
        gettext(locale, "What did I miss in my unread chats?"),
        gettext(
            locale,
            "Ask for access to my Family chat, then summarize today.",
        ),
        gettext(
            locale,
            "Draft a reply to the last message in Family, I'll approve it.",
        ),
    ]
}

/// The size of each step's drawing.
const DRAWING: Vec2 = vec2(44.0, 30.0);
/// Space between the page's sections.
const SECTION_GAP: f32 = 22.0;

/// Stable id of the server's switch, for tests and the demo.
pub fn switch_id() -> egui::Id {
    egui::Id::unique("agents-page-switch")
}

/// What the page has open, kept while the window lives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageState {
    /// Where the agent runs; until chosen, where it most likely does.
    pub reach: Option<Reach>,
    /// The setup command shows the token. Opening the page hides it again.
    pub token_shown: bool,
    pub advanced: bool,
    /// Scrolls the page to its end once, for screenshots of its lower half.
    #[cfg(any(test, feature = "demo"))]
    pub to_end: bool,
}

/// What the status line says about the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Off,
    Starting,
    Ready(u16),
    /// The app lock holds every tool call.
    Paused,
    Failed(String),
}

impl Health {
    pub fn of(enabled: bool, status: &Status, locked: bool) -> Self {
        match status {
            _ if !enabled => Self::Off,
            Status::Failed(reason) => Self::Failed(reason.clone()),
            Status::Running(_) if locked => Self::Paused,
            Status::Running(port) => Self::Ready(*port),
            Status::Off => Self::Starting,
        }
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical()
        .id_salt("agents-page")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 14,
                    right: 14,
                    top: 4,
                    bottom: 24,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    status(app, ui);
                    ui.add_space(SECTION_GAP);
                    connect(app, ui);
                    waiting(app, ui);
                    permissions(app, ui);
                    ui.add_space(SECTION_GAP);
                    advanced(app, ui);
                    #[cfg(any(test, feature = "demo"))]
                    if app.agents_page.to_end {
                        ui.scroll_to_cursor(Some(Align::BOTTOM));
                    }
                });
        });
}

/// "This Mac" where there is one, "This computer" elsewhere.
fn this_machine(locale: crate::i18n::Locale) -> Cow<'static, str> {
    if cfg!(target_os = "macos") {
        gettext(locale, "This Mac")
    } else {
        gettext(locale, "This computer")
    }
}

/// The server's state and the switch that turns it on and off.
fn status(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let locked = app.mcp.shared.state().app_locked;
    let health = Health::of(app.settings.mcp.enabled, &app.mcp.status, locked);
    let (title, detail, light) = match &health {
        Health::Off => (gettext(locale, "Off"), None, palette.dim),
        Health::Starting => (gettext(locale, "Starting…"), None, palette.warning),
        Health::Ready(port) => (
            if cfg!(target_os = "macos") {
                gettext(locale, "Ready on this Mac")
            } else {
                gettext(locale, "Ready on this computer")
            },
            Some(gettext(locale, "Port {port}").replace("{port}", &port.to_string())),
            palette.accent,
        ),
        Health::Paused => (
            gettext(locale, "Paused while BlazeFast is locked"),
            None,
            palette.warning,
        ),
        Health::Failed(reason) => (
            gettext(locale, "Couldn't start"),
            Some(reason.clone()),
            palette.danger,
        ),
    };
    card(ui, &palette, |ui| {
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.5, light);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut on = app.settings.mcp.enabled;
                let response = widgets::switch(ui, &palette, &mut on);
                theme::reveal_focus(&response);
                let label = gettext(locale, "MCP server");
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label.as_ref())
                });
                if response.changed() {
                    app.settings.mcp.enabled = on;
                    app.actions.push(Action::SettingsChanged);
                }
                ui.ctx()
                    .data_mut(|data| data.insert_temp(switch_id(), response.id));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    theme::text(ui, title.as_ref(), theme::semibold(14.0), palette.text);
                });
            });
        });
        if let Some(detail) = detail {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                theme::paragraph(ui, detail, theme::regular(12.5), palette.secondary);
            });
        }
    });
}

/// The three steps that connect an agent.
fn connect(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    heading(ui, &palette, &gettext(locale, "Connect your agent"));
    ui.add_space(4.0);

    step(
        ui,
        &palette,
        1,
        &gettext(locale, "Turn it on"),
        paint_toggle,
    );
    note(
        ui,
        &palette,
        &if cfg!(target_os = "macos") {
            gettext(
                locale,
                "Use the switch above. BlazeFast listens on this Mac only, at 127.0.0.1.",
            )
        } else {
            gettext(
                locale,
                "Use the switch above. BlazeFast listens on this computer only, at 127.0.0.1.",
            )
        },
    );
    ui.add_space(14.0);

    step(
        ui,
        &palette,
        2,
        &gettext(locale, "Add it to your agent"),
        paint_terminal,
    );
    add_to_agent(app, ui);
    ui.add_space(14.0);

    step(ui, &palette, 3, &gettext(locale, "Try it"), paint_approved);
    note(ui, &palette, &gettext(locale, "Ask your agent:"));
    for prompt in prompts(locale) {
        prompt_row(app, ui, &prompt);
    }
}

/// Step 2: where the agent runs, then the commands for it.
fn add_to_agent(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let mut reach = app
        .agents_page
        .reach
        .unwrap_or_else(|| app.settings.mcp.reach());
    let before = reach;
    segmented(
        ui,
        &palette,
        &[
            (Reach::Local, this_machine(locale)),
            (
                Reach::Tailnet,
                gettext(locale, "Another device on my tailnet"),
            ),
        ],
        &mut reach,
    );
    if reach != before {
        app.agents_page.reach = Some(reach);
    }
    ui.add_space(4.0);
    let port = match app.mcp.status {
        Status::Running(port) => port,
        _ => app.settings.mcp.port,
    };
    if reach == Reach::Tailnet {
        field_label(ui, &palette, &gettext(locale, "Tailnet name"));
        let current = app.settings.mcp.allowed_host.clone().unwrap_or_default();
        if let Some(name) = draft_field(
            ui,
            &palette,
            "agents-page-tailnet",
            current,
            "mini.example.ts.net",
            ui.available_width(),
        ) {
            let host = Some(name.trim().to_owned()).filter(|host| !host.is_empty());
            if host != app.settings.mcp.allowed_host {
                app.settings.mcp.allowed_host = host;
                app.actions.push(Action::SettingsChanged);
            }
        }
        field_label(
            ui,
            &palette,
            &gettext(locale, "HTTPS port for tailscale serve"),
        );
        if let Some(port) = draft_field(
            ui,
            &palette,
            "agents-page-serve-port",
            app.settings.mcp.serve_port.to_string(),
            "10443",
            80.0,
        ) && let Ok(port) = port.trim().parse::<u16>()
            && port != 0
            && port != app.settings.mcp.serve_port
        {
            app.settings.mcp.serve_port = port;
            app.actions.push(Action::SettingsChanged);
        }
        ui.add_space(4.0);
        note(
            ui,
            &palette,
            &if cfg!(target_os = "macos") {
                gettext(locale, "On this Mac, publish it to your tailnet:")
            } else {
                gettext(locale, "On this computer, publish it to your tailnet:")
            },
        );
        let serve = app.settings.mcp.serve_command(port);
        code_box(ui, &palette, &serve);
        ui.horizontal(|ui| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::Copy),
                &gettext(locale, "Copy"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CopyText(serve.clone()));
            }
        });
        ui.add_space(4.0);
        note(
            ui,
            &palette,
            &gettext(locale, "Then run this on the other device:"),
        );
    } else {
        note(ui, &palette, &gettext(locale, "Run this in a terminal:"));
    }
    match app.settings.mcp.url(reach, port) {
        Some(url) => {
            let token = app.mcp.cached_token().map(str::to_owned);
            let shown = token.is_some() && app.agents_page.token_shown;
            let command = match (&token, shown) {
                (Some(token), true) => crate::mcp::setup_command(&url, token),
                _ => crate::mcp::masked_setup_command(&url),
            };
            code_box(ui, &palette, &command);
            ui.horizontal(|ui| {
                if theme::soft_button(
                    ui,
                    &palette,
                    Some(Icon::Copy),
                    &gettext(locale, "Copy"),
                    false,
                )
                .clicked()
                {
                    app.actions
                        .push(Action::Agent(AgentAction::CopySetup(Some(reach))));
                }
                let (icon, label) = if shown {
                    (Icon::EyeOff, gettext(locale, "Hide"))
                } else {
                    (Icon::Eye, gettext(locale, "Show"))
                };
                let response = ui
                    .add_enabled_ui(token.is_some(), |ui| {
                        theme::soft_button(ui, &palette, Some(icon), &label, false)
                    })
                    .inner;
                let response = if token.is_none() {
                    response.on_disabled_hover_text(gettext(
                        locale,
                        "The token shows once the server is on.",
                    ))
                } else {
                    response
                };
                if response.clicked() {
                    app.agents_page.token_shown = !shown;
                }
            });
        }
        None => note(
            ui,
            &palette,
            &gettext(locale, "Enter the tailnet name to see the command."),
        ),
    }
    ui.add_space(2.0);
    theme::paragraph(
        ui,
        gettext(
            locale,
            "Works with Claude Code and any agent that speaks MCP over HTTP.",
        ),
        theme::regular(12.0),
        palette.secondary,
    );
}

/// One prompt to try, with a button that copies it.
fn prompt_row(app: &mut App, ui: &mut egui::Ui, prompt: &str) {
    let palette = app.palette;
    let copy = gettext(app.locale, "Copy");
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin {
            left: 10,
            right: 4,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::Copy,
                        15.0,
                        palette.secondary,
                        palette.text,
                        &copy,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::CopyText(prompt.to_owned()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        theme::paragraph(ui, prompt, theme::regular(13.0), palette.text);
                    });
                });
            });
        });
}

/// What waits for the owner's answer, hidden while nothing does.
fn waiting(app: &mut App, ui: &mut egui::Ui) {
    let items = crate::mcp::ui::waiting(app.agent_view());
    if items.is_empty() {
        return;
    }
    let palette = app.palette;
    ui.add_space(SECTION_GAP);
    heading(ui, &palette, &gettext(app.locale, "Waiting for you"));
    note(
        ui,
        &palette,
        &gettext(
            app.locale,
            "Agents wrote these replies; read each one in full before sending it.",
        ),
    );
    for item in items {
        crate::mcp::ui::item_card(app, ui, item);
    }
}

/// The chats agents may read on the account on screen, and the ways to
/// change that. Locked chats never appear.
fn permissions(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let account = app.account().id.clone();
    let allowed = allowed_chats(app);
    ui.add_space(SECTION_GAP);
    heading(ui, &palette, &gettext(locale, "Chat permissions"));
    if allowed.is_empty() {
        note(
            ui,
            &palette,
            &gettext(
                locale,
                "Agents can read no chats yet. They can ask, or you can allow one.",
            ),
        );
    }
    for (chat, name, access) in &allowed {
        card(ui, &palette, |ui| {
            theme::text(ui, name, theme::semibold(13.5), palette.text);
            crate::mcp::ui::access_switches(
                app,
                ui,
                account.clone(),
                chat,
                *access,
                &gettext(locale, "Can read"),
            );
        });
    }
    ui.add_space(2.0);
    let searching_id = egui::Id::unique("agents-page-allow-open");
    let confirm = egui::Id::unique("agents-page-revoke-confirm");
    let searching = ui.data(|data| data.get_temp(searching_id).unwrap_or(false));
    let asking = !allowed.is_empty() && ui.data(|data| data.get_temp(confirm).unwrap_or(false));
    if searching {
        allow_search(app, ui, &allowed, searching_id);
    } else if !asking {
        ui.horizontal_wrapped(|ui| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::Plus),
                &gettext(locale, "Allow a chat…"),
                false,
            )
            .clicked()
            {
                ui.data_mut(|data| data.insert_temp(searching_id, true));
            }
            if !allowed.is_empty()
                && theme::soft_button(ui, &palette, None, &gettext(locale, "Revoke all"), false)
                    .clicked()
            {
                ui.data_mut(|data| data.insert_temp(confirm, true));
            }
        });
    }
    if asking && !searching {
        card(ui, &palette, |ui| {
            theme::paragraph(
                ui,
                gettext(locale, "Agents lose access to every chat listed here."),
                theme::regular(13.0),
                palette.text,
            );
            ui.horizontal_wrapped(|ui| {
                if theme::pill_button(ui, &palette, &gettext(locale, "Revoke all"), true).clicked()
                {
                    app.actions
                        .push(Action::Agent(AgentAction::RevokeAll(account.clone())));
                    ui.data_mut(|data| data.remove::<bool>(confirm));
                }
                if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                    ui.data_mut(|data| data.remove::<bool>(confirm));
                }
            });
        });
    }
}

/// The chats of the account on screen agents may read, by name, with what
/// they may do there. Locked chats are left out.
pub fn allowed_chats(app: &App) -> Vec<(String, String, AgentAccess)> {
    let account = app.account().id.clone();
    let chats: Vec<(String, AgentAccess)> = app
        .mcp
        .shared
        .state()
        .account(&account)
        .map(|entry| {
            entry
                .approved_chats()
                .map(|(chat, access)| (chat.clone(), access))
                .collect()
        })
        .unwrap_or_default();
    let mut allowed: Vec<_> = chats
        .into_iter()
        .filter(|(chat, _)| app.chat(chat).is_some_and(|row| !row.locked))
        .map(|(chat, access)| {
            let name = app.chat_title_of(&chat);
            (chat, name, access)
        })
        .collect();
    allowed.sort_by_key(|(_, name, _)| name.to_lowercase());
    allowed
}

/// "Allow a chat…": a search over the chats agents cannot read yet, where a
/// click lets them read it.
fn allow_search(
    app: &mut App,
    ui: &mut egui::Ui,
    allowed: &[(String, String, AgentAccess)],
    open_id: egui::Id,
) {
    let palette = app.palette;
    let locale = app.locale;
    let text_id = egui::Id::unique("agents-page-allow-text");
    let mut text: String = ui.data(|data| data.get_temp(text_id).unwrap_or_default());
    let response = widgets::search_field(
        ui,
        &palette,
        egui::Id::unique("agents-page-allow-field"),
        &mut text,
        gettext(locale, "Search chats").as_ref(),
        ui.available_width(),
    );
    if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        ui.data_mut(|data| {
            data.remove::<bool>(open_id);
            data.remove::<String>(text_id);
        });
        return;
    }
    ui.data_mut(|data| data.insert_temp(text_id, text.clone()));
    let account = app.account().id.clone();
    for (chat, name) in allow_matches(app, allowed, &text) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        theme::reveal_focus(&response);
        if response.hovered() || response.has_focus() {
            widgets::highlight_card(ui, &palette, rect, palette.surface_hover);
        }
        let allow = gettext(locale, "Allow");
        let allow_galley =
            ui.painter()
                .layout_no_wrap(allow.to_string(), theme::medium(12.5), palette.accent);
        let room = rect.width() - allow_galley.size().x - 28.0;
        let name_galley = ui.painter().layout(
            name.clone(),
            theme::regular(13.5),
            palette.text,
            room.max(40.0),
        );
        ui.painter().galley(
            pos2(
                rect.left() + 8.0,
                rect.center().y - name_galley.size().y / 2.0,
            ),
            name_galley,
            palette.text,
        );
        ui.painter().galley(
            pos2(
                rect.right() - 8.0 - allow_galley.size().x,
                rect.center().y - allow_galley.size().y / 2.0,
            ),
            allow_galley,
            palette.accent,
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{allow} {name}"))
        });
        if response.clicked() {
            app.actions.push(Action::Agent(AgentAction::SetAccess {
                account: account.clone(),
                chat,
                access: AgentAccess {
                    read: true,
                    auto_send: false,
                },
            }));
            ui.data_mut(|data| {
                data.remove::<bool>(open_id);
                data.remove::<String>(text_id);
            });
        }
    }
    if theme::soft_button(ui, &palette, None, &gettext(locale, "Cancel"), false).clicked() {
        ui.data_mut(|data| {
            data.remove::<bool>(open_id);
            data.remove::<String>(text_id);
        });
    }
}

/// Up to six unlocked chats agents cannot read yet whose names hold
/// `needle`, ignoring case. Nothing for an empty search.
pub fn allow_matches(
    app: &App,
    allowed: &[(String, String, AgentAccess)],
    needle: &str,
) -> Vec<(String, String)> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    app.chats
        .iter()
        .filter(|chat| !chat.locked)
        .filter(|chat| !allowed.iter().any(|(id, _, _)| *id == chat.id))
        .map(|chat| (chat.id.clone(), app.chat_title_of(&chat.id)))
        .filter(|(_, name)| name.to_lowercase().contains(&needle))
        .take(6)
        .collect()
}

/// The server's port, a new token, and the warning, folded away.
fn advanced(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let open = app.agents_page.advanced;
    let label = gettext(locale, "Advanced");
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label.as_ref()));
    let tint = if response.hovered() {
        palette.text
    } else {
        palette.secondary
    };
    let chevron = Rect::from_min_size(pos2(rect.left(), rect.center().y - 8.0), Vec2::splat(16.0));
    theme::paint_icon(
        ui,
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        chevron,
        16.0,
        tint,
    );
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::semibold(13.0), tint);
    ui.painter().galley(
        pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0),
        galley,
        tint,
    );
    if response.clicked() {
        app.agents_page.advanced = !open;
    }
    if !open {
        return;
    }
    ui.add_space(4.0);
    field_label(ui, &palette, &gettext(locale, "MCP port, on 127.0.0.1"));
    if let Some(port) = draft_field(
        ui,
        &palette,
        "agents-page-port",
        app.settings.mcp.port.to_string(),
        "8765",
        80.0,
    ) && let Ok(port) = port.trim().parse::<u16>()
        && port != 0
        && port != app.settings.mcp.port
    {
        app.settings.mcp.port = port;
        app.actions.push(Action::SettingsChanged);
    }
    ui.add_space(6.0);
    let confirm = egui::Id::unique("agents-page-token-confirm");
    if ui.data(|data| data.get_temp(confirm).unwrap_or(false)) {
        card(ui, &palette, |ui| {
            theme::paragraph(
                ui,
                gettext(
                    locale,
                    "Agents set up with the current token stop working until you add them again.",
                ),
                theme::regular(13.0),
                palette.text,
            );
            ui.horizontal_wrapped(|ui| {
                if theme::pill_button(ui, &palette, &gettext(locale, "New token"), true).clicked() {
                    app.actions.push(Action::Agent(AgentAction::NewToken));
                    ui.data_mut(|data| data.remove::<bool>(confirm));
                }
                if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                    ui.data_mut(|data| data.remove::<bool>(confirm));
                }
            });
        });
    } else if theme::soft_button(
        ui,
        &palette,
        Some(Icon::Refresh),
        &gettext(locale, "New token"),
        false,
    )
    .clicked()
    {
        ui.data_mut(|data| data.insert_temp(confirm, true));
    }
    ui.add_space(6.0);
    theme::paragraph(
        ui,
        gettext(
            locale,
            "WhatsApp bans accounts it believes are automated. You approve every reply unless you allow a chat to skip it.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
}

fn heading(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    theme::text(ui, text, theme::bold(15.0), palette.text);
}

fn note(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    theme::paragraph(ui, text, theme::regular(13.0), palette.secondary);
}

fn field_label(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    theme::paragraph(ui, text, theme::medium(12.5), palette.secondary);
}

fn card(ui: &mut egui::Ui, palette: &Palette, contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

/// A text field that keeps its draft while focused and hands it back once,
/// when it loses focus.
fn draft_field(
    ui: &mut egui::Ui,
    palette: &Palette,
    name: &str,
    current: String,
    hint: &str,
    width: f32,
) -> Option<String> {
    let id = egui::Id::unique(("agents-page-draft", name));
    let mut draft = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or(current);
    let response = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .id_salt(name)
            .hint_text(hint)
            .font(theme::regular(13.0))
            .text_color(palette.text)
            .desired_width(width),
    );
    if response.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(id));
        return Some(draft);
    }
    if response.has_focus() {
        ui.data_mut(|data| data.insert_temp(id, draft));
    }
    None
}

/// A command in a monospaced box, wrapped to the column's width.
fn code_box(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    let fill = if palette.dark {
        palette.window.lerp_to_gamma(palette.surface, 0.35)
    } else {
        palette.surface
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS_SMALL))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(egui::FontId::monospace(12.0))
                        .color(palette.text),
                )
                .wrap()
                .selectable(false),
            );
        });
}

/// Two or more choices in one track; they stack when the column is too
/// narrow for their labels side by side.
fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    palette: &Palette,
    options: &[(T, Cow<'_, str>)],
    selected: &mut T,
) {
    let font = theme::medium(12.5);
    let width = ui.available_width();
    let height = 30.0;
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), palette.text)
        })
        .collect();
    let inset = 3.0;
    let each = (width - 2.0 * inset) / options.len() as f32;
    let side_by_side = galleys.iter().all(|galley| galley.size().x + 16.0 <= each);
    let rows = if side_by_side { 1 } else { options.len() };
    let (track, _) = ui.allocate_exact_size(
        vec2(width, rows as f32 * (height - 2.0 * inset) + 2.0 * inset),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(track, CornerRadius::same(theme::RADIUS), palette.surface);
    for (index, ((value, label), galley)) in options.iter().zip(galleys).enumerate() {
        let segment = if side_by_side {
            Rect::from_min_size(
                pos2(
                    track.left() + inset + index as f32 * each,
                    track.top() + inset,
                ),
                vec2(each, height - 2.0 * inset),
            )
        } else {
            Rect::from_min_size(
                pos2(
                    track.left() + inset,
                    track.top() + inset + index as f32 * (height - 2.0 * inset),
                ),
                vec2(width - 2.0 * inset, height - 2.0 * inset),
            )
        };
        let id = egui::Id::unique(("agents-page-segment", index));
        let response = ui
            .interact(segment, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        theme::reveal_focus(&response);
        let on = *selected == *value;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label.as_ref())
        });
        if response.clicked() {
            *selected = *value;
        }
        if on {
            let fill = if palette.dark {
                palette.surface_active
            } else {
                palette.panel
            };
            ui.painter()
                .rect_filled(segment, CornerRadius::same(theme::RADIUS - 2), fill);
            if !palette.dark {
                ui.painter().rect_stroke(
                    segment,
                    CornerRadius::same(theme::RADIUS - 2),
                    Stroke::new(1.0, palette.outline),
                    egui::StrokeKind::Inside,
                );
            }
        } else if response.hovered() {
            ui.painter().rect_filled(
                segment,
                CornerRadius::same(theme::RADIUS - 2),
                palette.surface_hover,
            );
        }
        let color = if on { palette.text } else { palette.secondary };
        ui.painter()
            .galley(segment.center() - galley.size() / 2.0, galley, color);
    }
}

/// A step's number, its title, and its drawing on the right.
fn step(
    ui: &mut egui::Ui,
    palette: &Palette,
    number: u8,
    title: &str,
    draw: fn(&egui::Painter, Rect, &Palette),
) {
    let (row, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), DRAWING.y + 4.0), Sense::hover());
    let circle = pos2(row.left() + 11.0, row.center().y);
    ui.painter()
        .circle_filled(circle, 11.0, palette.accent.gamma_multiply(0.16));
    let digit =
        ui.painter()
            .layout_no_wrap(number.to_string(), theme::semibold(12.0), palette.accent);
    ui.painter()
        .galley(circle - digit.size() / 2.0, digit, palette.accent);
    let drawing = Rect::from_min_size(
        pos2(row.right() - DRAWING.x, row.center().y - DRAWING.y / 2.0),
        DRAWING,
    );
    let room = (drawing.left() - row.left() - 40.0).max(40.0);
    let title = ui
        .painter()
        .layout(title.to_owned(), theme::semibold(14.0), palette.text, room);
    ui.painter().galley(
        pos2(row.left() + 30.0, row.center().y - title.size().y / 2.0),
        title,
        palette.text,
    );
    if ui.is_rect_visible(drawing) {
        draw(ui.painter(), drawing, palette);
    }
}

/// The tile every drawing sits on.
fn tile(painter: &egui::Painter, rect: Rect, palette: &Palette) {
    let fill = if palette.dark {
        palette.surface
    } else {
        palette.accent.gamma_multiply(0.08)
    };
    painter.rect_filled(rect, CornerRadius::same(7), fill);
}

/// Step 1: a switch, on.
fn paint_toggle(painter: &egui::Painter, rect: Rect, palette: &Palette) {
    tile(painter, rect, palette);
    let track = Rect::from_center_size(rect.center(), vec2(26.0, 14.0));
    painter.rect_filled(track, 7.0, palette.accent);
    painter.circle_filled(
        pos2(track.right() - 7.0, track.center().y),
        5.0,
        palette.on_accent,
    );
}

/// Step 2: a terminal window with a prompt.
fn paint_terminal(painter: &egui::Painter, rect: Rect, palette: &Palette) {
    tile(painter, rect, palette);
    let window = Rect::from_center_size(rect.center(), vec2(28.0, 20.0));
    let stroke = Stroke::new(1.4, palette.secondary);
    painter.rect_stroke(window, 3.0, stroke, egui::StrokeKind::Inside);
    let bar = window.top() + 5.0;
    painter.line_segment(
        [
            pos2(window.left() + 1.0, bar),
            pos2(window.right() - 1.0, bar),
        ],
        Stroke::new(1.0, palette.secondary),
    );
    for index in 0..3 {
        painter.circle_filled(
            pos2(window.left() + 3.5 + index as f32 * 3.0, window.top() + 2.6),
            0.9,
            palette.secondary,
        );
    }
    let accent = Stroke::new(1.6, palette.accent);
    let x = window.left() + 5.0;
    let y = bar + 7.0;
    painter.add(egui::Shape::line(
        vec![pos2(x, y - 3.0), pos2(x + 3.0, y), pos2(x, y + 3.0)],
        accent,
    ));
    painter.line_segment([pos2(x + 6.0, y + 3.0), pos2(x + 12.0, y + 3.0)], accent);
}

/// Step 3: a chat bubble with a check in it.
fn paint_approved(painter: &egui::Painter, rect: Rect, palette: &Palette) {
    tile(painter, rect, palette);
    let bubble = Rect::from_center_size(rect.center() - vec2(0.0, 1.5), vec2(26.0, 17.0));
    let fill = palette.accent.gamma_multiply(0.22);
    painter.rect_filled(bubble, 6.0, fill);
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(bubble.left() + 5.0, bubble.bottom() - 1.0),
            pos2(bubble.left() + 11.0, bubble.bottom() - 1.0),
            pos2(bubble.left() + 4.0, bubble.bottom() + 4.5),
        ],
        fill,
        Stroke::NONE,
    ));
    let c = bubble.center();
    painter.add(egui::Shape::line(
        vec![
            pos2(c.x - 5.0, c.y + 0.5),
            pos2(c.x - 1.5, c.y + 3.5),
            pos2(c.x + 5.0, c.y - 3.5),
        ],
        Stroke::new(1.8, palette.accent),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_line_follows_the_switch_the_server_and_the_lock() {
        assert_eq!(Health::of(false, &Status::Running(1), false), Health::Off);
        assert_eq!(Health::of(true, &Status::Off, false), Health::Starting);
        assert_eq!(
            Health::of(true, &Status::Running(8765), false),
            Health::Ready(8765)
        );
        assert_eq!(
            Health::of(true, &Status::Running(8765), true),
            Health::Paused
        );
        assert_eq!(
            Health::of(true, &Status::Failed("port in use".into()), false),
            Health::Failed("port in use".into())
        );
    }
}
