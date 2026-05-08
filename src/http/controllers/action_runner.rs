use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use tokio::sync::RwLock;

use crate::http::dto::{ActionAck, ActionState, ActionStatus, ApiError, ApiResult};
use crate::orchestration::TimeProvider;

/// Simple in-memory registry for actions.
#[derive(Debug, Default, Clone)]
pub struct ActionRegistry {
    inner: Arc<RwLock<BTreeMap<String, ActionStatus>>>,
}

impl ActionRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(BTreeMap::new())),
        }
    }

    pub async fn register(&self, action_id: &str, now: DateTime<Utc>) -> ActionStatus {
        let status = ActionStatus {
            action_id: action_id.to_string(),
            state: ActionState::Accepted,
            updated_at: now,
            error: None,
            exit_code: None,
        };
        self.inner
            .write()
            .await
            .insert(action_id.to_string(), status.clone());
        status
    }

    pub async fn set_running(&self, action_id: &str, now: DateTime<Utc>) -> Option<ActionStatus> {
        self.update_state(action_id, ActionState::Running, now, None, None)
            .await
    }

    pub async fn set_succeeded(&self, action_id: &str, now: DateTime<Utc>) -> Option<ActionStatus> {
        self.update_state(action_id, ActionState::Succeeded, now, None, Some(0))
            .await
    }

    pub async fn set_failed(
        &self,
        action_id: &str,
        now: DateTime<Utc>,
        error: String,
    ) -> Option<ActionStatus> {
        self.set_failed_with_code(action_id, now, None, error).await
    }

    /// Fail the action and optionally attach an exit code.
    pub async fn set_failed_with_code(
        &self,
        action_id: &str,
        now: DateTime<Utc>,
        exit_code: Option<i32>,
        error: String,
    ) -> Option<ActionStatus> {
        self.update_state(action_id, ActionState::Failed, now, Some(error), exit_code)
            .await
    }

    pub async fn get(&self, action_id: &str) -> Option<ActionStatus> {
        self.inner.read().await.get(action_id).cloned()
    }

    async fn update_state(
        &self,
        action_id: &str,
        state: ActionState,
        now: DateTime<Utc>,
        error: Option<String>,
        exit_code: Option<i32>,
    ) -> Option<ActionStatus> {
        let mut guard = self.inner.write().await;
        if let Some(st) = guard.get_mut(action_id) {
            st.state = state;
            st.updated_at = now;
            st.error = error;
            st.exit_code = exit_code;
            return Some(st.clone());
        }
        None
    }
}

/// Universal mechanism for executing asynchronous operations with status tracking.
/// Eliminates duplication of the register → spawn → set_running → result → set_succeeded/failed pattern
#[derive(Clone)]
pub struct ActionRunner {
    registry: ActionRegistry,
    time: Arc<dyn TimeProvider>,
}

impl ActionRunner {
    pub fn new(registry: ActionRegistry, time: Arc<dyn TimeProvider>) -> Self {
        Self { registry, time }
    }

    /// Starts an operation with automatic status management.
    /// Returns ActionAck with action_id for subsequent polling.
    pub async fn run<F, Fut>(&self, message: &str, operation: F) -> ApiResult<ActionAck>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let id = uuid::Uuid::new_v4().to_string();
        let now = self.time.now_utc();
        self.registry.register(&id, now).await;

        let registry = self.registry.clone();
        let time = self.time.clone();
        let id_clone = id.clone();
        let msg = message.to_string();

        tokio::spawn(async move {
            let _ = registry.set_running(&id_clone, time.now_utc()).await;

            match operation().await {
                Ok(_) => {
                    let _ = registry.set_succeeded(&id_clone, time.now_utc()).await;
                }
                Err(e) => {
                    let _ = registry
                        .set_failed(&id_clone, time.now_utc(), e.to_string())
                        .await;
                }
            }
        });

        Ok(ActionAck {
            action_id: id,
            accepted_at: now,
            message: Some(msg),
        })
    }

    /// Get action status by ID
    pub async fn get_status(&self, action_id: &str) -> ApiResult<ActionStatus> {
        self.registry
            .get(action_id)
            .await
            .ok_or_else(|| ApiError::ActionNotFound {
                id: action_id.to_string(),
            })
    }

    /// Get direct access to registry (for specific cases like ephemeral)
    pub fn registry(&self) -> &ActionRegistry {
        &self.registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn should_register_and_transition() {
        let reg = ActionRegistry::new();
        let now = Utc::now();
        let id = "a1";
        let s = reg.register(id, now).await;
        assert_eq!(s.state, ActionState::Accepted);
        let s2 = reg.set_running(id, now).await.unwrap();
        assert_eq!(s2.state, ActionState::Running);
        let s3 = reg.set_succeeded(id, now).await.unwrap();
        assert_eq!(s3.state, ActionState::Succeeded);
    }

    #[tokio::test]
    async fn should_set_failed_with_error() {
        let reg = ActionRegistry::new();
        let id = "b1";
        reg.register(id, Utc::now()).await;
        let s = reg.set_failed(id, Utc::now(), "oops".into()).await.unwrap();
        assert_eq!(s.state, ActionState::Failed);
        assert_eq!(s.error.as_deref(), Some("oops"));
    }

    #[derive(Clone)]
    struct FixedTime(DateTime<Utc>);
    impl TimeProvider for FixedTime {
        fn now_utc(&self) -> DateTime<Utc> {
            self.0
        }
        fn started_at(&self) -> DateTime<Utc> {
            self.0
        }
    }

    #[tokio::test]
    async fn action_runner_should_handle_success() {
        let reg = ActionRegistry::new();
        let time = Arc::new(FixedTime(Utc::now()));
        let runner = ActionRunner::new(reg.clone(), time);

        let ack = runner.run("test", || async { Ok(()) }).await.unwrap();

        // Wait for the background task to complete
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let status = reg.get(&ack.action_id).await.unwrap();
        assert_eq!(status.state, ActionState::Succeeded);
    }

    #[tokio::test]
    async fn action_runner_should_handle_failure() {
        let reg = ActionRegistry::new();
        let time = Arc::new(FixedTime(Utc::now()));
        let runner = ActionRunner::new(reg.clone(), time);

        let ack = runner
            .run("test", || async { Err(anyhow::anyhow!("failed")) })
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let status = reg.get(&ack.action_id).await.unwrap();
        assert_eq!(status.state, ActionState::Failed);
        assert!(status.error.is_some());
    }
}
