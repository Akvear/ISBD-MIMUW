//! DBMS server with API specified in `interface/dbmsInterface.yaml``

mod api;
mod copy;
mod executor;
mod metastore;
mod model;
mod planner;
mod query;
mod select;

use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7777);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    let data_dir = std::env::var("DATA_DIR").unwrap_or_else(|_| "metastore_data".to_string());
    let data_path = std::path::PathBuf::from(&data_dir);
    if !data_path.exists() {
        std::fs::create_dir_all(&data_path).expect("failed to create data directory");
    }

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to open port");
    println!("listening on {addr}");
    println!("data directory: {data_dir}");

    axum::serve(listener, api::router(data_path))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server failed");
    println!("server stopped");
}

/// Resolves on Ctrl+C (SIGINT) or SIGTERM (`docker stop`).
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to listen for Ctrl+C");
    };
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to listen for SIGTERM")
            .recv()
            .await;
    };
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    println!("shutdown signal received");
}
