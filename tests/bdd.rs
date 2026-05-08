//! Behavior-Driven Development (BDD) tests for runr.
//!
//! This test suite uses Cucumber to verify system behavior through Gherkin feature files.
//! Tests are organized by feature and cover end-to-end scenarios including service lifecycle,
//! timers, graceful shutdown, and various configuration options.
//!
//! ## Running tests
//!
//! Run all tests:
//! ```bash
//! make cucumber
//! ```
//!
//! Run specific feature file:
//! ```bash
//! make cucumber FEATURE=bootstrap.feature
//! ```
//!
//! Run tests by tag (single tag or comma-separated):
//! ```bash
//! TAGS=@slow make cucumber
//! TAGS=@smoke,@critical make cucumber
//! ```

mod helpers;

mod bdd {
    pub mod helpers;
    pub mod steps;
}

use bdd::steps::{SupervisorWorld, cleanup_scenario};
use clap::Parser;
use cucumber::World;
use cucumber::WriterExt;
use tracing_subscriber::EnvFilter;

#[derive(Default)]
struct FailedScenariosWriter {
    failed_scenarios: Vec<String>,
    scenario_failed: std::collections::HashMap<String, bool>,
}

impl<W: World + std::fmt::Debug> cucumber::Writer<W> for FailedScenariosWriter {
    type Cli = cucumber::cli::Empty;

    async fn handle_event(
        &mut self,
        ev: cucumber::parser::Result<cucumber::Event<cucumber::event::Cucumber<W>>>,
        _cli: &Self::Cli,
    ) {
        use cucumber::event::{Cucumber, Feature, Rule};

        if let Ok(cucumber::Event { value: ev, .. }) = ev {
            match ev {
                Cucumber::Feature(_feature, feat_ev) => match feat_ev {
                    Feature::Scenario(scenario, retryable) => {
                        self.handle_scenario_event(
                            &scenario.name,
                            &retryable.event,
                            retryable.retries,
                        );
                    }
                    Feature::Rule(_rule, Rule::Scenario(scenario, retryable)) => {
                        self.handle_scenario_event(
                            &scenario.name,
                            &retryable.event,
                            retryable.retries,
                        );
                    }
                    _ => {}
                },
                Cucumber::Finished => {
                    self.print_failed_scenarios();
                }
                _ => {}
            }
        }
    }
}

impl Drop for FailedScenariosWriter {
    fn drop(&mut self) {
        self.print_failed_scenarios();
    }
}

impl FailedScenariosWriter {
    fn print_failed_scenarios(&mut self) {
        if !self.failed_scenarios.is_empty() {
            eprintln!("\n========================================");
            eprintln!("FAILED SCENARIOS (permanent failures):");
            for name in &self.failed_scenarios {
                eprintln!("  - {}", name);
            }
            eprintln!("========================================\n");
            // Clear to avoid double printing on Drop if Finished was already called
            self.failed_scenarios.clear();
        }
    }

    fn handle_scenario_event(
        &mut self,
        name: &str,
        event: &cucumber::event::Scenario<impl World + std::fmt::Debug>,
        retries: Option<cucumber::event::Retries>,
    ) {
        use cucumber::event::{Scenario, Step};

        match event {
            Scenario::Started => {
                self.scenario_failed.insert(name.to_string(), false);
            }
            Scenario::Step(_, Step::Failed(..)) | Scenario::Background(_, Step::Failed(..)) => {
                self.scenario_failed.insert(name.to_string(), true);
            }
            Scenario::Hook(_, cucumber::event::Hook::Failed(..)) => {
                self.scenario_failed.insert(name.to_string(), true);
            }
            Scenario::Finished => {
                let failed = self.scenario_failed.remove(name).unwrap_or(false);
                if failed {
                    let is_last = retries.map(|r| r.left == 0).unwrap_or(true);
                    if is_last && !self.failed_scenarios.contains(&name.to_string()) {
                        self.failed_scenarios.push(name.to_string());
                    }
                } else {
                    self.failed_scenarios.retain(|n| n != name);
                }
            }
            _ => {}
        }
    }
}

impl<W: World + std::fmt::Debug> cucumber::writer::Stats<W> for FailedScenariosWriter {
    fn passed_steps(&self) -> usize {
        0
    }
    fn skipped_steps(&self) -> usize {
        0
    }
    fn failed_steps(&self) -> usize {
        0
    }
    fn retried_steps(&self) -> usize {
        0
    }
    fn parsing_errors(&self) -> usize {
        0
    }
    fn hook_errors(&self) -> usize {
        0
    }
}

impl cucumber::writer::Normalized for FailedScenariosWriter {}

/// Parse TAGS environment variable into a list of tags.
/// Supports comma-separated tags like "@smoke,@critical" or single tag "@slow".
/// Tags can be specified with or without @ prefix.
fn parse_tags_filter() -> Vec<String> {
    std::env::var("TAGS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if let Some(stripped) = s.strip_prefix('@') {
                stripped.to_string()
            } else {
                s
            }
        })
        .collect()
}

/// Check if a feature or scenario matches any of the required tags.
/// Returns true if no tags filter is set, or if any tag matches.
fn matches_tags(
    feature_tags: &[String],
    scenario_tags: &[String],
    required_tags: &[String],
) -> bool {
    if required_tags.is_empty() {
        return true;
    }

    // Check if any required tag is present in feature or scenario tags
    required_tags.iter().any(|required| {
        feature_tags.iter().any(|t| t == required) || scenario_tags.iter().any(|t| t == required)
    })
}

#[tokio::main]
async fn main() {
    // Initialize tracing based on RUST_LOG environment variable
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let args = std::env::args().filter(|arg| arg != "debug" && arg != "--nocapture");
    // Check if running in embedded mode (inside Docker with runr as PID 1)
    let mut pid1 = std::env::var("RUNR_MODE_EMBEDDED").is_ok();
    let filtered_args: Vec<String> = args
        .filter(|arg| {
            if arg == "--pid1" {
                pid1 = true;
                false
            } else {
                true
            }
        })
        .collect();

    let opts = cucumber::cli::Opts::<
        cucumber::parser::basic::Cli,
        cucumber::runner::basic::Cli,
        cucumber::writer::basic::Cli,
    >::parse_from(filtered_args);

    if pid1 {
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg(
                "docker ps -aq --filter 'name=runr-test-' | xargs docker rm -f 2>/dev/null || true",
            )
            .status();

        unsafe {
            std::env::set_var("RUNR_MODE_PID1", "1");
        }
    }

    // Parse tags filter from environment variable
    let tags_filter = parse_tags_filter();

    // Parse BDD_FILTER for feature file filtering (comma-separated filename prefixes)
    let bdd_filter: Vec<String> = std::env::var("BDD_FILTER")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let writer = FailedScenariosWriter::default();

    let runner = SupervisorWorld::cucumber()
        .with_cli(opts)
        .fail_on_skipped()
        .fail_fast()
        .retries(2)
        .max_concurrent_scenarios(5)
        .with_writer(
            cucumber::writer::Basic::stdout()
                .summarized()
                .tee::<SupervisorWorld, _>(writer),
        )
        .after(|_feature, _rule, _scenario, _ev, world| {
            Box::pin(async move {
                if let Some(w) = world {
                    cleanup_scenario(w).await;
                }
            })
        });

    let result = runner
        .filter_run("tests/bdd/features", move |feature, _rule, scenario| {
            // Filter by feature filename prefix if BDD_FILTER is set
            if !bdd_filter.is_empty() {
                let filename = feature
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !bdd_filter.iter().any(|prefix| filename.starts_with(prefix)) {
                    return false;
                }
            }

            // Skip @linux-only tagged features/scenarios on macOS unless in PID1 (Docker) mode
            #[cfg(target_os = "macos")]
            {
                let has_linux_only = feature
                    .tags
                    .iter()
                    .any(|t| t == "linux-only" || t == "linux_only")
                    || scenario
                        .tags
                        .iter()
                        .any(|t| t == "linux-only" || t == "linux_only");
                if !pid1 && has_linux_only {
                    return false;
                }
            }

            // Skip @pid1-only tagged features/scenarios unless in PID1 mode
            {
                let has_pid1_only = feature
                    .tags
                    .iter()
                    .any(|t| t == "pid1-only" || t == "pid1_only")
                    || scenario
                        .tags
                        .iter()
                        .any(|t| t == "pid1-only" || t == "pid1_only");
                if !pid1 && has_pid1_only {
                    return false;
                }
            }

            // Filter by tags if TAGS environment variable is set
            if !tags_filter.is_empty() {
                return matches_tags(&feature.tags, &scenario.tags, &tags_filter);
            }

            true
        })
        .await;

    use cucumber::writer::Stats;
    if result.failed_steps() > 0 {
        std::process::exit(1);
    }
}
