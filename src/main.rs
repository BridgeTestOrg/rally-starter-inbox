use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rally_inbox::config::{DrainConfig, ServeConfig};
use rally_inbox::{AppState, app, db};

#[derive(Parser)]
#[command(name = "rally-inbox", about = "Rally webhook inbox")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP server on PORT (default 3000).
    Serve,
    /// Process up to LIMIT stored events, then exit.
    Drain {
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Serve => run_serve(),
        Command::Drain { limit } => run_drain(limit),
    }
}

/// Validates settings and initializes the database before binding; any
/// failure exits 1 without listening. Never prints setting values.
fn run_serve() -> ExitCode {
    let config = match ServeConfig::from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("serve: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = db::init(&config.db_path) {
        eprintln!(
            "serve: database initialization failed: {}",
            db::describe_error(&err, &config.db_path)
        );
        return ExitCode::FAILURE;
    }
    let port = config.port;
    let state = AppState::from(config);

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("serve: could not start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(listener) => listener,
            Err(err) => {
                eprintln!("serve: could not listen on PORT: {err}");
                return ExitCode::FAILURE;
            }
        };
        match axum::serve(listener, app(state)).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("serve: server error: {err}");
                ExitCode::FAILURE
            }
        }
    })
}

/// One-shot processing. Every stdout write is one JSON line.
#[allow(unused_variables)] // `limit` is used once event processing (RIN-4) lands.
fn run_drain(limit: u32) -> ExitCode {
    let config = match DrainConfig::from_env() {
        Ok(config) => config,
        Err(err) => {
            println!(r#"{{"error":"config_error"}}"#);
            eprintln!("drain: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = db::init(&config.db_path) {
        println!(r#"{{"error":"database_error"}}"#);
        eprintln!(
            "drain: database initialization failed: {}",
            db::describe_error(&err, &config.db_path)
        );
        return ExitCode::FAILURE;
    }
    not_implemented()
}

/// Placeholder until event processing (RIN-4) replaces it.
fn not_implemented() -> ExitCode {
    println!(r#"{{"error":"not_implemented"}}"#);
    eprintln!("drain is not implemented yet");
    ExitCode::FAILURE
}
