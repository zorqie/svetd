mod engine;
mod input;
mod param;
mod timing;
mod output;
pub mod store;
pub mod settings;

use crate::engine::Engine;

fn main() {
    env_logger::init_from_env(env_logger::Env::new().filter_or("LOG_LEVEL", "debug"));

    let settings = settings::Settings::new().expect("Failed to load settings");

    let e = Engine::new(settings);
    let mut handle = e.start();
    let mut shutdown_rx = handle.shutdown_receiver();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed to create signal runtime");

    rt.block_on(async move {
        let wait_cli = async {
            if *shutdown_rx.borrow_and_update() {
                return;
            }
            while shutdown_rx.changed().await.is_ok() {
                if *shutdown_rx.borrow() {
                    return;
                }
            }
        };

        #[cfg(unix)]
        let wait_terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut sigterm) => {
                    sigterm.recv().await;
                }
                Err(err) => {
                    log::error!("Failed to install SIGTERM handler: {}", err);
                    std::future::pending::<()>().await;
                }
            }
        };

        #[cfg(not(unix))]
        let wait_terminate = std::future::pending::<()>();

        tokio::select! {
            res = tokio::signal::ctrl_c() => {
                if let Err(err) = res {
                    log::error!("Failed to listen for Ctrl-C: {}", err);
                } else {
                    log::info!("Received Ctrl-C signal");
                }
            }
            _ = wait_terminate => {
                log::info!("Received SIGTERM signal");
            }
            _ = wait_cli => {
                log::info!("Shutdown requested via CLI");
            }
        }

        // Second Ctrl-C while shutting down forces an immediate exit
        let force_exit = tokio::spawn(async {
            if tokio::signal::ctrl_c().await.is_ok() {
                log::warn!("Second Ctrl-C received; forcing immediate exit");
                std::process::exit(130);
            }
        });

        let _ = tokio::task::spawn_blocking(move || {
            handle.shutdown();
            drop(e);
        })
        .await;

        force_exit.abort();
    });
}
