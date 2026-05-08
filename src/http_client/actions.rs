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

    pub async fn wait(&self, id: &str) -> Result<()> {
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
                dto::ActionState::Accepted | dto::ActionState::Running => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
    }
}
