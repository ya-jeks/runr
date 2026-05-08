use crate::helpers::supervisor::create_supervisor;
use crate::helpers::tester::SupervisorTester;
use cucumber::World;
use std::collections::HashMap;

#[derive(Debug, World)]
#[world(init = Self::new)]
pub struct SupervisorWorld {
    pub tester: Option<Box<dyn SupervisorTester>>,
    pub last_action_id: Option<String>,
    pub saved_pids: HashMap<String, i32>,
    pub saved_background_id: Option<String>,
    /// Short ID prefix (first N chars of saved_background_id)
    pub saved_short_id: Option<String>,
    /// List of saved background IDs for ordering tests
    pub saved_background_ids: Vec<String>,
}

impl SupervisorWorld {
    pub async fn new() -> Self {
        Self {
            tester: None,
            last_action_id: None,
            saved_pids: HashMap::new(),
            saved_background_id: None,
            saved_short_id: None,
            saved_background_ids: Vec::new(),
        }
    }

    pub async fn get_tester(&mut self) -> &mut dyn SupervisorTester {
        if self.tester.is_none() {
            let mut tester = create_supervisor().await;
            tester.start().await.expect("Failed to start supervisor");
            self.tester = Some(tester);
        }
        self.tester
            .as_mut()
            .expect("Tester should be initialized")
            .as_mut()
    }

    pub fn get_saved_pid(&self, key: &str) -> i32 {
        self.saved_pids
            .get(key)
            .copied()
            .unwrap_or_else(|| panic!("Saved PID '{}' not found", key))
    }

    /// Get or create tester without starting the supervisor.
    /// Use this when you need to configure the tester before starting.
    pub async fn get_or_create_tester(&mut self) -> &mut dyn SupervisorTester {
        if self.tester.is_none() {
            self.tester = Some(create_supervisor().await);
        }
        self.tester
            .as_mut()
            .expect("Tester should be initialized")
            .as_mut()
    }

    pub async fn stop_tester(&mut self) {
        if let Some(tester) = self.tester.as_mut() {
            let _ = tester.stop().await;
        }
    }
}

pub async fn cleanup_scenario(world: &mut SupervisorWorld) {
    if let Some(mut tester) = world.tester.take() {
        let _ = tester.stop().await;
    }
}
