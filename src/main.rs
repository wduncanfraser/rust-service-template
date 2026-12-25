//! Runs the Todo API server.

use std::future::IntoFuture;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;

use rust_service_template::app::{self, AppState};
use rust_service_template::config::Config;
use rust_service_template::core::error::ErrorChain;
use rust_service_template::http::middleware;
use rust_service_template::telemetry::{self, Telemetry};

#[tokio::main]
async fn main() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("configuration error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let telemetry = match telemetry::init(&config.log_level) {
        Ok(telemetry) => telemetry,
        Err(error) => {
            eprintln!("telemetry error: {}", ErrorChain(&error));
            return ExitCode::FAILURE;
        }
    };
    middleware::install_panic_hook();

    let code = match run(&config, &telemetry).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %ErrorChain(error.as_ref()), "server failed");
            ExitCode::FAILURE
        }
    };
    // Shutdown blocks while it flushes spans: keep it off the async workers.
    let _ = tokio::task::spawn_blocking(move || telemetry.shutdown()).await;
    code
}

/// Serves and runs the job workers until a shutdown signal, then gives in-flight requests and running jobs up to the
/// shutdown timeout to finish.
async fn run(config: &Config, telemetry: &Telemetry) -> Result<(), Box<dyn std::error::Error>> {
    let state = AppState::new(config, telemetry.metrics.clone())?;
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.server.port));
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!(%address, "listening");
    let workers = state.jobs.start();

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app::router(state))
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .into_future();
    let mut server = std::pin::pin!(server);

    tokio::select! {
        result = &mut server => return Ok(result?),
        () = shutdown_signal() => {}
    }
    tracing::info!(timeout = ?config.server.shutdown_timeout, "shutting down");
    let _ = stop.send(());
    let (finished, ()) = tokio::join!(
        tokio::time::timeout(config.server.shutdown_timeout, server),
        workers.stop(config.server.shutdown_timeout),
    );
    if let Ok(result) = finished {
        Ok(result?)
    } else {
        tracing::warn!("shutdown timeout elapsed with requests still in flight");
        Ok(())
    }
}

/// Completes on Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "can't listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "can't listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
