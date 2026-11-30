//! A Model Context Protocol server inside ZapFast, for AI agents the owner
//! runs on their own machines.
//!
//! Agents see a chat's messages only after the owner allowed it, once, for
//! that chat. Every reply waits for the owner unless they chose to let that
//! chat's replies go out without asking. Those choices are made only in the
//! window or the menu-bar item; nothing an agent sends can make them.

pub mod hub;
pub mod pending;
pub mod server;
pub mod text;
pub mod token;
pub mod tools;

#[cfg(test)]
mod tests;

use tokio::sync::oneshot;

pub use crate::backend::AgentSender;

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
            Self::NotReady => "ZapFast is still syncing this account",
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

/// The message id a sent reply got, or why it did not go out.
pub type SendResult = Result<String, AgentRefusal>;
pub type SendReply = oneshot::Sender<SendResult>;
