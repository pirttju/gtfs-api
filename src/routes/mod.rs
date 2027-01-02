pub mod departures;
pub mod feeds;
pub mod live;
pub mod vehicles;

use crate::state::AppState;
use axum::routing::get;
use axum::Router;
use std::collections::HashMap;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        // Feeds & global live map
        .route("/api/v1/feeds", get(feeds::list_feeds))
        .route("/api/v1/vehicles/live", get(live::live_vehicles))
        // Per-feed static reference & alerts
        .route("/api/v1/feeds/{slug}/routes", get(feeds::list_routes))
        .route("/api/v1/feeds/{slug}/routes/{route_id}", get(feeds::get_route))
        .route("/api/v1/feeds/{slug}/stops", get(feeds::search_stops))
        .route("/api/v1/feeds/{slug}/stops/all", get(feeds::list_all_stops))
        .route("/api/v1/feeds/{slug}/stops/{stop_id}", get(feeds::get_stop))
        .route("/api/v1/feeds/{slug}/alerts", get(feeds::list_alerts))
        // Departures, trip executions, blocks & punctuality
        .route(
            "/api/v1/feeds/{slug}/stops/{stop_id}/departures",
            get(departures::stop_departures),
        )
        .route(
            "/api/v1/feeds/{slug}/trips/{service_date}/{trip_id}",
            get(departures::trip_execution_detail),
        )
        .route(
            "/api/v1/feeds/{slug}/blocks/{service_date}/{block_id}",
            get(departures::block_executions),
        )
        .route(
            "/api/v1/feeds/{slug}/routes/{route_id}/punctuality",
            get(departures::route_punctuality),
        )
        // Vehicle search, live lookup & 7-day history
        .route("/api/v1/feeds/{slug}/vehicles", get(vehicles::search_vehicles))
        .route(
            "/api/v1/feeds/{slug}/vehicles/{vehicle_id}/live",
            get(live::live_vehicle_by_id),
        )
        .route(
            "/api/v1/feeds/{slug}/vehicles/{vehicle_id}/trips",
            get(vehicles::vehicle_trips),
        )
        .route(
            "/api/v1/feeds/{slug}/vehicles/{vehicle_id}/positions",
            get(vehicles::vehicle_positions),
        )
        .with_state(state)
}