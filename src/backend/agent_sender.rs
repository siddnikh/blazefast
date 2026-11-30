//! The MCP server's only way into an account's worker.

use tokio::sync::{mpsc, oneshot};

use super::Command;
use crate::mcp::{AgentApproval, DownloadResult, SendResult};
use crate::model::ChatId;

/// Sends a reply in a chat that lets replies go out without asking, fetches
/// one attachment in a chat agents may read, or keeps its transcript, and
/// nothing else: the
/// commands it carries stay out of the server's reach. The worker checks the
/// permissions itself.
#[derive(Clone)]
pub struct AgentSender(mpsc::UnboundedSender<Command>);

impl AgentSender {
    pub(super) fn new(commands: mpsc::UnboundedSender<Command>) -> Self {
        Self(commands)
    }

    #[cfg(test)]
    pub(crate) fn for_test(commands: mpsc::UnboundedSender<Command>) -> Self {
        Self(commands)
    }

    pub fn send_auto(
        &self,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
    ) -> oneshot::Receiver<SendResult> {
        let (reply, answer) = oneshot::channel();
        let _ = self.0.send(Command::AgentSendText {
            chat,
            text,
            quoting,
            approval: AgentApproval::AutoSend,
            reply,
        });
        answer
    }

    /// Asks for one attachment, answered once it is in the media cache.
    pub fn download(
        &self,
        chat: ChatId,
        message: String,
        card: Option<usize>,
    ) -> oneshot::Receiver<DownloadResult> {
        let (reply, answer) = oneshot::channel();
        let _ = self.0.send(Command::AgentDownload {
            chat,
            message,
            card,
            reply,
        });
        answer
    }

    /// Keeps a transcript in the archive, beside its message.
    pub fn keep_transcript(
        &self,
        chat: ChatId,
        message: String,
        transcript: crate::archive::AgentTranscript,
    ) {
        let _ = self.0.send(Command::AgentTranscript {
            chat,
            message,
            transcript,
        });
    }
}
