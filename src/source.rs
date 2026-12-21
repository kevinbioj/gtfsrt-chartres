//! GTFS-RT feeds published by Navineo, the AVL system of Filibus.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use prost::Message;
use reqwest::Client;

use crate::gtfs_rt::FeedMessage;

pub const TRIP_UPDATES_URL: &str =
    "https://navineo.filibus.sae-chartres.ovh:4435/ProfilGtfsRt2_0RSProducer-FILIBUS/TripUpdate.pb";
pub const VEHICLE_POSITIONS_URL: &str =
    "https://navineo.filibus.sae-chartres.ovh:4435/ProfilGtfsRt2_0RSProducer-FILIBUS/VehiclePosition.pb";

const TIMEOUT: Duration = Duration::from_secs(10);

pub async fn fetch(client: &Client, url: &str) -> Result<FeedMessage> {
    let response = client.get(url).timeout(TIMEOUT).send().await?;
    let status = response.status();
    ensure!(status.is_success(), "Got HTTP {} from '{url}'", status.as_u16());
    FeedMessage::decode(response.bytes().await?).with_context(|| format!("Invalid GTFS-RT feed at '{url}'"))
}
