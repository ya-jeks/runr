use anyhow::{Result, anyhow};

use super::transport::{HttpTransport, url_escape};
use crate::http::dto;

/// Actions-related API methods (status, wait).
pub struct ActionsApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> ActionsApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    pub async fn status(&self, id: &str) -> Result<dto::ActionStatus> {
        self.transport
            .get_json(&format!("/api/v1/actions/{}", url_escape(id)))
            .await
    }

    /// Longest time `wait` polls. A stop may legitimately take the whole
    /// `TimeoutStopSec` of a service, so it is generous; it only guards against
    /// hanging forever when the supervisor is stuck.
    const ACTION_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

    pub async fn wait(&self, id: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Self::ACTION_WAIT_TIMEOUT;
        loop {
            let st = self.status(id).await?;
            match st.state {
                dto::ActionState::Succeeded => return Ok(()),
                dto::ActionState::Failed => {
                    let mut msg = st.error.unwrap_or_else(|| "action failed".into());
                    if let Some(code) = st.exit_code {
                        msg = format!("{} (exit_code={})", msg, code);
                    }
                    return Err(anyhow!(msg));
                }
                state @ (dto::ActionState::Accepted | dto::ActionState::Running) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(anyhow!(
                            "timeout waiting for action {id}: still {state:?} after {:?}; the action keeps running in the supervisor",
                            Self::ACTION_WAIT_TIMEOUT
                        ));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
    }
}
