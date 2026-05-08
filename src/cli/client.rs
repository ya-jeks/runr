use anyhow::Result;
use runr::http_client::RunrClient;

use crate::cli::Cli;

/// Create HTTP client from CLI configuration.
pub fn make_client(cli: &Cli) -> Result<RunrClient> {
    RunrClient::from_api_addr(&cli.http_listen_api)
}
