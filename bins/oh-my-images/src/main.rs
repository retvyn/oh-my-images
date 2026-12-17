use std::process::ExitCode;

use clap::Parser;
use oh_my_images::{Cli, init_tracing, run_cli};
use tracing::error;

#[tokio::main]
async fn main() -> ExitCode {
    omi_core::crypto::install_default_tls_provider();
    let cli = Cli::parse();
    let _log_guard = init_tracing();
    match run_cli(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!(err = %err, "command failed");
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
