//! Entry point. Two modes:
//!
//! * `--compile-worker` — read one job from stdin, write one result to stdout, exit.
//!   Spawned by the server; not meant to be run by hand.
//! * `--check-config` — read all settings, print what they lead to, exit.
//! * default — serve.

use std::process::ExitCode;

use typst_mcp::config::{Config, unknown_settings};
use typst_mcp::mcp::TypstMcp;
use typst_mcp::server::{Server, init_tracing};
use typst_mcp::spawn::WORKER_FLAG;
use typst_mcp::templates::Catalog;
use typst_mcp::worker;

fn main() -> ExitCode {
    // Checked before anything else and before any runtime starts: a worker is a plain
    // synchronous process that does exactly one thing.
    if std::env::args().any(|a| a == WORKER_FLAG) {
        return ExitCode::from(worker::run() as u8);
    }

    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--check-config") => {
            return match check_config() {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("typst-mcp: {err:#}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(other) => {
            eprintln!("typst-mcp: unknown option {other}; the only one is --check-config");
            return ExitCode::FAILURE;
        }
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("could not start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(serve()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // Configuration errors arrive here, before a port is bound. Printing to
            // stderr as well as tracing means the message survives a logging setup
            // that has not been initialised yet.
            eprintln!("typst-mcp: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Contacts nobody and writes nothing.
fn check_config() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    let templates = Catalog::load(
        &config.template_dir,
        config.private_template_dir.as_deref(),
        &config.private_template_tenants,
    )?;
    let tools = TypstMcp::router(&config.tool_access)?.list_all();
    println!("Settings are valid.");
    let names = std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned());
    for name in unknown_settings(names) {
        println!("Unknown setting, ignored: {name}");
    }
    println!("Address:    {}", config.mcp_resource_url());
    println!(
        "Sign-in:    {}",
        config
            .oidc
            .as_ref()
            .map_or("off, so /mcp is off", |oidc| oidc.issuer.as_str())
    );
    println!("API keys:   {}", config.api_keys.len());
    println!(
        "Templates:  {} for everyone, {} private",
        templates.public_set().len(),
        templates.private_len()
    );
    println!("Tools ({}):", tools.len());
    for tool in tools {
        let reads = tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true);
        println!(
            "  {} ({})",
            tool.name,
            if reads { "reads" } else { "changes data" }
        );
    }
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    let _telemetry = init_tracing(config.log_json)?;
    Server::build(config)?.serve().await
}
