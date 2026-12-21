//! Latest state of the source feeds, and the feeds published from it.

use std::sync::Mutex;

use indexmap::IndexMap;

use crate::gtfs_rt::{
    FeedEntity, FeedHeader, FeedMessage, Incrementality, TripScheduleRelationship, TripUpdate, VehiclePosition,
};

/// Age, in seconds, from which data is no longer published.
const MAX_AGE: i64 = 10 * 60;

#[derive(Default)]
pub struct Store {
    trip_updates: Mutex<Snapshot>,
    vehicle_positions: Mutex<Snapshot>,
}

/// Entities of a source feed. Each one is a full dataset: a new snapshot replaces the previous one.
#[derive(Default)]
struct Snapshot {
    /// Unix timestamp, in seconds, at which the source built the feed.
    timestamp: i64,
    entities: Vec<FeedEntity>,
}

impl Store {
    /// Replaces the trip updates, and returns how many were kept.
    pub fn update_trip_updates(&self, message: FeedMessage, now: i64) -> usize {
        let snapshot = Snapshot::new(message, now, |entity, timestamp| {
            let mut trip_update = entity.trip_update?;
            let id = format!("ET:{}", trip_id(&trip_update)?);
            if trip_update.stop_time_update.is_empty() && !is_canceled(&trip_update) {
                return None;
            }
            trip_update.timestamp.get_or_insert(timestamp);
            Some(FeedEntity { id: Some(id), trip_update: Some(trip_update), vehicle: None })
        });
        replace(&self.trip_updates, snapshot)
    }

    /// Replaces the vehicle positions, and returns how many were kept.
    pub fn update_vehicle_positions(&self, message: FeedMessage, now: i64) -> usize {
        let snapshot = Snapshot::new(message, now, |entity, timestamp| {
            let mut vehicle = entity.vehicle?;
            vehicle.position?;
            // Vehicles which are not on a trip are left out
            vehicle.trip.as_ref()?.trip_id.as_ref().filter(|id| !id.is_empty())?;
            let vehicle_id = vehicle.vehicle.as_ref().and_then(|descriptor| descriptor.id.clone()).or(entity.id)?;
            vehicle.timestamp.get_or_insert(timestamp);
            Some(FeedEntity { id: Some(format!("VM:{vehicle_id}")), trip_update: None, vehicle: Some(vehicle) })
        });
        replace(&self.vehicle_positions, snapshot)
    }

    pub fn trip_updates(&self, now: i64) -> FeedMessage {
        feed(self.trip_updates.lock().unwrap().entities(now), now)
    }

    pub fn vehicle_positions(&self, now: i64) -> FeedMessage {
        feed(self.vehicle_positions.lock().unwrap().entities(now), now)
    }

    pub fn combined(&self, now: i64) -> FeedMessage {
        let mut entities = self.trip_updates.lock().unwrap().entities(now);
        entities.extend(self.vehicle_positions.lock().unwrap().entities(now));
        feed(entities, now)
    }
}

impl Snapshot {
    /// `convert` is given each entity along with the timestamp of the feed. The last entity wins for a given id.
    fn new(message: FeedMessage, now: i64, convert: impl Fn(FeedEntity, u64) -> Option<FeedEntity>) -> Self {
        let timestamp = message
            .header
            .and_then(|header| header.timestamp)
            .filter(|&timestamp| timestamp != 0)
            .unwrap_or(now as u64);
        let entities: IndexMap<_, _> = message
            .entity
            .into_iter()
            .filter_map(|entity| convert(entity, timestamp))
            .map(|entity| (entity.id.clone(), entity))
            .collect();
        Self { timestamp: timestamp as i64, entities: entities.into_values().collect() }
    }

    /// Entities to publish: none once the source stopped updating the feed, and no vehicle which stopped reporting.
    fn entities(&self, now: i64) -> Vec<FeedEntity> {
        if is_expired(self.timestamp, now) {
            return Vec::new();
        }
        let is_lost = |vehicle: &VehiclePosition| vehicle.timestamp.is_some_and(|at| is_expired(at as i64, now));
        self.entities.iter().filter(|entity| !entity.vehicle.as_ref().is_some_and(is_lost)).cloned().collect()
    }
}

fn replace(current: &Mutex<Snapshot>, snapshot: Snapshot) -> usize {
    let count = snapshot.entities.len();
    *current.lock().unwrap() = snapshot;
    count
}

fn is_expired(timestamp: i64, now: i64) -> bool {
    now.saturating_sub(timestamp) >= MAX_AGE
}

fn trip_id(trip_update: &TripUpdate) -> Option<&str> {
    trip_update.trip.as_ref()?.trip_id.as_deref().filter(|id| !id.is_empty())
}

/// Canceled trips have no stop time updates.
fn is_canceled(trip_update: &TripUpdate) -> bool {
    let relationship = trip_update.trip.as_ref().and_then(|trip| trip.schedule_relationship);
    [TripScheduleRelationship::Canceled, TripScheduleRelationship::Deleted]
        .iter()
        .any(|&canceled| relationship == Some(canceled.into()))
}

fn feed(entity: Vec<FeedEntity>, now: i64) -> FeedMessage {
    let header = FeedHeader {
        gtfs_realtime_version: Some("2.0".to_owned()),
        incrementality: Some(Incrementality::FullDataset.into()),
        timestamp: Some(now as u64),
    };
    FeedMessage { header: Some(header), entity }
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;
    use crate::gtfs_rt::{Position, StopTimeUpdate, TripDescriptor, VehicleDescriptor};

    const NOW: i64 = 1_800_000_000;

    fn trip(id: &str) -> Option<TripDescriptor> {
        Some(TripDescriptor { trip_id: Some(id.to_owned()), ..Default::default() })
    }

    fn trip_update(id: &str, trip_id: &str, stops: usize) -> FeedEntity {
        let stop_time_update = vec![StopTimeUpdate { stop_sequence: Some(3), ..Default::default() }; stops];
        let trip_update = TripUpdate { trip: trip(trip_id), stop_time_update, ..Default::default() };
        FeedEntity { id: Some(id.to_owned()), trip_update: Some(trip_update), vehicle: None }
    }

    fn vehicle(id: &str, trip_id: &str, timestamp: Option<i64>) -> FeedEntity {
        let vehicle = VehiclePosition {
            trip: trip(trip_id),
            position: Some(Position { latitude: Some(48.44), longitude: Some(1.48), ..Default::default() }),
            vehicle: Some(VehicleDescriptor { id: Some(id.to_owned()), ..Default::default() }),
            timestamp: timestamp.map(|timestamp| timestamp as u64),
            ..Default::default()
        };
        FeedEntity { id: Some(format!("source-{id}")), trip_update: None, vehicle: Some(vehicle) }
    }

    fn ids(feed: &FeedMessage) -> Vec<&str> {
        feed.entity.iter().map(|entity| entity.id.as_deref().unwrap()).collect()
    }

    #[test]
    fn publishes_both_kinds_with_distinct_ids() {
        let store = Store::default();
        store.update_trip_updates(feed(vec![trip_update("1", "8_2C2506830", 1)], NOW), NOW);
        store.update_vehicle_positions(feed(vec![vehicle("1", "8_2C2506830", None)], NOW), NOW);

        let combined = store.combined(NOW);
        assert_eq!(ids(&combined), ["ET:8_2C2506830", "VM:1"]);
        assert_eq!(combined.entity[1].vehicle.as_ref().unwrap().timestamp, Some(NOW as u64));
        assert_eq!(ids(&store.trip_updates(NOW)), ["ET:8_2C2506830"]);
        assert_eq!(ids(&store.vehicle_positions(NOW)), ["VM:1"]);
        assert_eq!(FeedMessage::decode(combined.encode_to_vec().as_slice()).unwrap(), combined);
    }

    #[test]
    fn leaves_out_unusable_entities() {
        let store = Store::default();
        let mut canceled = trip_update("3", "canceled", 0);
        canceled.trip_update.as_mut().unwrap().trip.as_mut().unwrap().schedule_relationship =
            Some(TripScheduleRelationship::Canceled.into());
        let entities = vec![trip_update("1", "", 1), trip_update("2", "empty", 0), canceled];
        assert_eq!(store.update_trip_updates(feed(entities, NOW), NOW), 1);
        assert_eq!(ids(&store.trip_updates(NOW)), ["ET:canceled"]);

        let mut unlocated = vehicle("2", "T", None);
        unlocated.vehicle.as_mut().unwrap().position = None;
        assert_eq!(store.update_vehicle_positions(feed(vec![vehicle("1", "", None), unlocated], NOW), NOW), 0);
    }

    #[test]
    fn new_snapshots_replace_previous_ones() {
        let store = Store::default();
        store.update_trip_updates(feed(vec![trip_update("1", "A", 1), trip_update("2", "B", 1)], NOW), NOW);
        store.update_trip_updates(feed(vec![trip_update("1", "B", 1)], NOW), NOW);
        assert_eq!(ids(&store.trip_updates(NOW)), ["ET:B"]);
    }

    #[test]
    fn stale_data_expires() {
        let store = Store::default();
        let entities = vec![vehicle("lost", "A", Some(NOW - MAX_AGE)), vehicle("live", "B", Some(NOW))];
        store.update_vehicle_positions(feed(entities, NOW), NOW);
        store.update_trip_updates(feed(vec![trip_update("1", "A", 1)], NOW), NOW);

        assert_eq!(ids(&store.combined(NOW)), ["ET:A", "VM:live"]);
        assert!(store.combined(NOW + MAX_AGE).entity.is_empty());
    }

    #[test]
    fn json_follows_the_protobuf_mapping() {
        let json = serde_json::to_value(feed(vec![vehicle("1", "T", Some(NOW))], NOW)).unwrap();
        assert_eq!(json["header"]["incrementality"], "FULL_DATASET");
        assert_eq!(json["entity"][0]["vehicle"]["timestamp"], NOW.to_string());
        assert_eq!(json["entity"][0]["vehicle"]["trip"]["tripId"], "T");
    }
}
