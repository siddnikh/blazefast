//! The MCP server's only way into an account's worker.

use tokio::sync::{mpsc, oneshot};

use super::Command;
use crate::mcp::{AgentApproval, SendResult};
use crate::model::ChatId;

/// Sends a reply in a chat that lets replies go out without asking, and
/// nothing else: the commands it carries stay out of the server's reach. The
/// worker checks that permission itself before anything leaves.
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
}
