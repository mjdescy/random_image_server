use std::path::PathBuf;

use chrono::Local;
use clap::{Parser, Subcommand};
use random_image_core::config::Config;
use random_image_core::db::Database;
use random_image_core::{order, scan};
use random_image_server::{build_router, run_daemon, sync_libraries, AppState};
use tokio::sync::watch;

#[derive(Parser, Debug)]
#[command(
    name = "random-image-server",
    version,
    about = "HTTP image viewer with per-user random ordering and a scanning daemon"
)]
struct Cli {
    /// Path to the JSONC configuration file
    #[arg(
        long,
        global = true,
        env = "RIS_CONFIG",
        default_value = "/etc/random-image-server/config.jsonc"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the web server and the filesystem scanning daemon (default)
    Serve {
        /// Do not run the in-process filesystem watcher/fallback scanner
        #[arg(long)]
        no_daemon: bool,
    },
    /// Scan libraries once and update the database (usable from a systemd timer)
    Scan,
    /// Regenerate the randomized image order for every user
    Shuffle,
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

async fn run() -> Result<(), String> {
    let cli = Cli::parse();
    init_tracing();
    let config = Config::from_file(&cli.config).map_err(|err| err.to_string())?;

    match cli.command.unwrap_or(Command::Serve { no_daemon: false }) {
        Command::Scan => {
            let db = Database::open(&config.database_path).map_err(|err| err.to_string())?;
            let report = scan::sync_scan(&db, &config).map_err(|err| err.to_string())?;
            let scheduled = config.daily_time().map_err(|err| err.to_string())?;
            let shuffled = order::maybe_run_daily_shuffle(&db, scheduled, &Local::now())
                .map_err(|err| err.to_string())?;
            println!(
                "scan complete: added={} updated={} removed={} total={} shuffled={}",
                report.added, report.updated, report.removed, report.total, shuffled
            );
            Ok(())
        }
        Command::Shuffle => {
            let db = Database::open(&config.database_path).map_err(|err| err.to_string())?;
            let users = order::regenerate_all_orders(&db).map_err(|err| err.to_string())?;
            let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
            db.set_meta(order::LAST_SHUFFLE_META_KEY, &today)
                .map_err(|err| err.to_string())?;
            println!("regenerated image order for {users} user(s)");
            Ok(())
        }
        Command::Serve { no_daemon } => {
            let db = Database::open(&config.database_path).map_err(|err| err.to_string())?;
            let listen = config.listen_addr().map_err(|err| err.to_string())?;
            let state = AppState::new(config, db);

            // Populate the database before accepting requests so the viewer
            // has an order ready on the very first visit.
            sync_libraries(&state)
                .await
                .map_err(|err| err.to_string())?;

            let listener = tokio::net::TcpListener::bind(listen)
                .await
                .map_err(|err| format!("cannot bind {listen}: {err}"))?;
            tracing::info!(
                address = %listen,
                "HTTP server listening (HTTP only; put it behind a reverse proxy for HTTPS)"
            );

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let daemon_handle = if no_daemon {
                drop(shutdown_rx);
                None
            } else {
                let daemon_state = state.clone();
                Some(tokio::spawn(async move {
                    if let Err(err) = run_daemon(daemon_state, shutdown_rx).await {
                        tracing::error!(error = %err, "scanner daemon stopped with an error");
                    }
                }))
            };

            let app = build_router(state);
            let serve_result = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown_signal())
                .await;

            let _ = shutdown_tx.send(true);
            if let Some(handle) = daemon_handle {
                let _ = handle.await;
            }
            serve_result.map_err(|err| format!("server error: {err}"))
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn cli_parses_defaults_and_subcommands() {
        let cli = Cli::try_parse_from(["random-image-server"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(
            cli.config,
            PathBuf::from("/etc/random-image-server/config.jsonc")
        );

        let cli = Cli::try_parse_from([
            "random-image-server",
            "--config",
            "/tmp/a.jsonc",
            "serve",
            "--no-daemon",
        ])
        .unwrap();
        assert_eq!(cli.config, PathBuf::from("/tmp/a.jsonc"));
        assert!(matches!(
            cli.command,
            Some(Command::Serve { no_daemon: true })
        ));

        let cli = Cli::try_parse_from(["random-image-server", "scan"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Scan)));
        let cli = Cli::try_parse_from(["random-image-server", "shuffle"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Shuffle)));
    }
}
