use codex_protocol::pins::PinBoard;

use super::CodexThread;

impl CodexThread {
    pub async fn read_pins(&self) -> anyhow::Result<PinBoard> {
        self.session.read_pins().await
    }
}
