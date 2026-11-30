//! The window's agent controls: the dialog listing what waits for the owner,
//! the cards it and the AI agents page share, and the chat info panel's
//! permissions.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use super::AgentAction;
use crate::app::App;
use crate::archive::AgentAccess;
use crate::model::{Action, Chat};
use crate::theme::{self, Icon};

pub(crate) struct Waiting {
    id: String,
    chat: String,
    text: Option<String>,
}

/// Everything waiting, replies first, each under the chat it belongs to.
pub(crate) fn waiting(view: super::tray::View) -> Vec<Waiting> {
    view.replies
        .into_iter()
        .map(|reply| Waiting {
            id: reply.id,
            chat: reply.chat,
            text: Some(reply.text),
        })
        .chain(view.access.into_iter().map(|request| Waiting {
            id: request.id,
            chat: request.chat,
            text: None,
        }))
        .collect()
}

/// Everything waiting, each reply in full under the chat it goes to.
pub fn review(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let view = app.agent_view();
    ui.horizontal(|ui| {
        theme::text(
            ui,
            crate::i18n::gettext(locale, "AI agents"),
            theme::bold(18.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(4.0);
    let waiting = waiting(view);
    if waiting.is_empty() {
        theme::paragraph(
            ui,
            crate::i18n::gettext(locale, "Nothing is waiting for you."),
            theme::regular(13.5),
            palette.secondary,
        );
        return;
    }
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            locale,
            "Agents wrote these replies; read each one in full before sending it.",
        ),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("agent-requests")
        .max_height((ui.ctx().content_rect().height() - 200.0).max(160.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for item in waiting {
                item_card(app, ui, item);
                ui.add_space(8.0);
            }
        });
}

/// One waiting reply in full, or one read request, with its answers.
pub(crate) fn item_card(app: &mut App, ui: &mut egui::Ui, item: Waiting) {
    let palette = app.palette;
    let locale = app.locale;
    Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let chat = super::text::menu_name(&item.chat);
            match &item.text {
                Some(text) => {
                    theme::paragraph(
                        ui,
                        crate::i18n::gettext(locale, "Agent's draft reply to {chat}:")
                            .replace("{chat}", &chat),
                        theme::semibold(13.5),
                        palette.text,
                    );
                    ui.add_space(4.0);
                    // The whole draft, never cut short: the dialog scrolls.
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text)
                                .font(theme::regular(13.5))
                                .color(palette.text),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if theme::pill_button(
                            ui,
                            &palette,
                            &crate::i18n::gettext(locale, "Send"),
                            true,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Send {
                                id: item.id.clone(),
                                always: false,
                            }));
                        }
                        if theme::pill_button(
                            ui,
                            &palette,
                            &crate::i18n::gettext(locale, "Send and always allow"),
                            false,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Send {
                                id: item.id.clone(),
                                always: true,
                            }));
                        }
                        if theme::pill_button(
                            ui,
                            &palette,
                            &crate::i18n::gettext(locale, "Discard"),
                            false,
                        )
                        .clicked()
                        {
                            app.actions
                                .push(Action::Agent(AgentAction::Discard(item.id.clone())));
                        }
                    });
                }
                None => {
                    theme::paragraph(
                        ui,
                        crate::i18n::gettext(locale, "An agent asks to read {chat}.")
                            .replace("{chat}", &chat),
                        theme::semibold(13.5),
                        palette.text,
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if theme::pill_button(
                            ui,
                            &palette,
                            &crate::i18n::gettext(locale, "Allow reading"),
                            true,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Answer {
                                id: item.id.clone(),
                                allow: true,
                            }));
                        }
                        if theme::pill_button(
                            ui,
                            &palette,
                            &crate::i18n::gettext(locale, "Deny"),
                            false,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::Agent(AgentAction::Answer {
                                id: item.id.clone(),
                                allow: false,
                            }));
                        }
                    });
                }
            }
        });
}

/// What agents may do in this chat, with switches to change it.
pub fn info_access(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    if app.chat(chat).is_none_or(|row: &Chat| row.locked) {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let account = app.account().id.clone();
    let access = app.mcp.access(&account, chat);
    // Shown while the server is off too, so a permission can still be taken
    // back.
    if !app.settings.mcp.enabled && !access.read {
        return;
    }
    ui.add_space(8.0);
    theme::text(
        ui,
        crate::i18n::gettext(locale, "AI agents"),
        theme::regular(13.5),
        palette.secondary,
    );
    access_switches(
        app,
        ui,
        account,
        chat,
        access,
        &crate::i18n::gettext(locale, "Can read this chat"),
    );
}

/// The two switches for a chat's access, the second only while agents may
/// read it, asking for any change as the owner's choice.
pub(crate) fn access_switches(
    app: &mut App,
    ui: &mut egui::Ui,
    account: crate::model::AccountId,
    chat: &str,
    access: AgentAccess,
    read_label: &str,
) {
    let mut wanted = access;
    switch_row(app, ui, read_label, &mut wanted.read);
    if access.read {
        switch_row(
            app,
            ui,
            &crate::i18n::gettext(app.locale, "Replies go out without asking"),
            &mut wanted.auto_send,
        );
    }
    let wanted = AgentAccess {
        read: wanted.read,
        auto_send: wanted.read && wanted.auto_send,
    };
    if wanted != access {
        app.actions.push(Action::Agent(AgentAction::SetAccess {
            account,
            chat: chat.to_owned(),
            access: wanted,
        }));
    }
}

fn switch_row(app: &App, ui: &mut egui::Ui, label: &str, on: &mut bool) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        // The label wraps in what the switch leaves, so a narrow column
        // never pushes the switch out of its card.
        let room = (ui.available_width() - 40.0 - ui.spacing().item_spacing.x).max(40.0);
        ui.scope(|ui| {
            ui.set_max_width(room);
            theme::paragraph(ui, label, theme::regular(13.5), palette.text);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let response = crate::ui::widgets::switch(ui, &palette, on);
            theme::reveal_focus(&response);
            let selected = *on;
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, label)
            });
        });
    });
}
