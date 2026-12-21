mod feed;
mod gtfs_rt;
mod server;
mod source;

use std::{env, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use jiff::Timestamp;
use reqwest::Client;
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep},
};

use crate::feed::Store;

const DEFAULT_PORT: u16 = 3000;
const REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// Default of Node.js, used before the Rust port.
const USER_AGENT: &str = "node";

const BANNER: &str = r" ,----.,--------.,------.,---.        ,------.,--------.  ,-----.,--.                      ,--.                        
'  .-./'--.  .--'|  .---'   .-',-----.|  .--. '--.  .--' '  .--./|  ,---.  ,--,--.,--.--.,-'  '-.,--.--. ,---.  ,---.  
|  | .---.|  |   |  `--,`.  `-.'-----'|  '--'.'  |  |    |  |    |  .-.  |' ,-.  ||  .--''-.  .-'|  .--'| .-. :(  .-'  
'  '--'  ||  |   |  |`  .-'    |      |  |\  \   |  |    '  '--'\|  | |  |\ '-'  ||  |     |  |  |  |   \   --..-'  `) 
 `------' `--'   `--'   `-----'       `--' '--'  `--'     `-----'`--' `--' `--`--'`--'     `--'  `--'    `----'`----'";

#[tokio::main]
async fn main() -> Result<()> {
    println!("{BANNER}");

    tokio::select! {
        result = run() => result,
        result = shutdown_signal() => result,
    }
}

async fn run() -> Result<()> {
    let port = match env::var("PORT") {
        Ok(port) => port.parse().with_context(|| format!("Invalid PORT '{port}'"))?,
        Err(_) => DEFAULT_PORT,
    };

    let store = Arc::new(Store::default());
    let listener = TcpListener::bind(("0.0.0.0", port)).await.with_context(|| format!("Unable to bind port {port}"))?;
    println!("➔ Listening on :{port}");
    tokio::spawn(axum::serve(listener, server::router(store.clone())).into_future());

    let client = Client::builder().user_agent(USER_AGENT).build()?;

    loop {
        let started_at = Instant::now();

        // A failing feed does not prevent the other one from being updated
        let (trip_updates, vehicle_positions) = tokio::join!(
            source::fetch(&client, source::TRIP_UPDATES_URL),
            source::fetch(&client, source::VEHICLE_POSITIONS_URL),
        );

        match trip_updates {
            Ok(message) => println!("✓ Updated {} trip updates.", store.update_trip_updates(message, now())),
            Err(error) => eprintln!("✘ Failed to update trip updates: {error:#}"),
        }
        match vehicle_positions {
            Ok(message) => println!("✓ Updated {} vehicle positions.", store.update_vehicle_positions(message, now())),
            Err(error) => eprintln!("✘ Failed to update vehicle positions: {error:#}"),
        }

        sleep(REFRESH_INTERVAL.saturating_sub(started_at.elapsed())).await;
    }
}

/// Resolves on SIGINT or SIGTERM. Explicit handlers are needed as the process is PID 1 in its container.
async fn shutdown_signal() -> Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    Ok(())
}

/// Current Unix timestamp, in seconds.
pub fn now() -> i64 {
    Timestamp::now().as_second()
}
