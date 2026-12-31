use crate::error::ApiError;
use crate::routes::departures::{map_trip_summary, DateRangeQuery, TripExecutionSummary};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct VehicleSearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct VehicleSummaryDto {
    pub vehicle_id: String,
    pub vehicle_label: Option<String>,
    pub vehicle_license_plate: Option<String>,
    pub last_route_id: Option<String>,
    pub last_route_short_name: Option<String>,
    pub last_trip_id: String,
    pub last_service_date: NaiveDate,
    pub last_seen_at: DateTime<Utc>,
}

/// `GET /api/v1/feeds/{slug}/vehicles?q=4021` — Search vehicles seen over the last 7 days.
pub async fn search_vehicles(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<VehicleSearchQuery>,
) -> Result<Json<Vec<VehicleSummaryDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let pattern = q
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));

    let rows = client
        .query(
            "SELECT DISTINCT ON (vehicle_id)
                    vehicle_id, vehicle_label, vehicle_license_plate,
                    route_id, route_short_name, trip_id, service_date, last_rt_update_at
             FROM gtfs_history.trip_executions
             WHERE feed_id = $1
               AND vehicle_id IS NOT NULL
               AND (
                   $2::text IS NULL
                   OR vehicle_id ILIKE $2
                   OR vehicle_label ILIKE $2
                   OR vehicle_license_plate ILIKE $2
               )
             ORDER BY vehicle_id, last_rt_update_at DESC
             LIMIT $3",
            &[&feed.feed_id, &pattern, &limit],
        )
        .await?;

    let items = rows
        .into_iter()
        .map(|r| VehicleSummaryDto {
            vehicle_id: r.get(0),
            vehicle_label: r.get(1),
            vehicle_license_plate: r.get(2),
            last_route_id: r.get(3),
            last_route_short_name: r.get(4),
            last_trip_id: r.get(5),
            last_service_date: r.get(6),
            last_seen_at: r.get(7),
        })
        .collect();

    Ok(Json(items))
}

/// `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/trips?from=YYYY-MM-DD&to=YYYY-MM-DD`
pub async fn vehicle_trips(
    State(state): State<AppState>,
    Path((slug, vehicle_id)): Path<(String, String)>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<Vec<TripExecutionSummary>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let today = Utc::now().with_timezone(&feed.timezone).date_naive();
    let to = q.to.unwrap_or(today);
    let from = q.from.unwrap_or_else(|| to - Duration::days(7));

    let client = state.pg.get().await?;
    let rows = client
        .query(
            "SELECT service_date, trip_id, route_id, route_short_name, route_type,
                    direction_id, trip_headsign, block_id,
                    scheduled_start_at, scheduled_end_at, schedule_relationship,
                    vehicle_id, vehicle_label, vehicle_license_plate,
                    last_delay_sec, last_rt_update_at
             FROM gtfs_history.trip_executions
             WHERE feed_id = $1
               AND vehicle_id = $2
               AND service_date BETWEEN $3 AND $4
             ORDER BY service_date DESC, scheduled_start_at DESC NULLS LAST, last_rt_update_at DESC
             LIMIT 500",
            &[&feed.feed_id, &vehicle_id, &from, &to],
        )
        .await?;

    Ok(Json(rows.iter().map(map_trip_summary).collect()))
}

#[derive(Deserialize)]
pub struct PositionsQuery {
    /// RFC3339 start timestamp (default: 6 hours ago).
    pub from: Option<DateTime<Utc>>,
    /// RFC3339 end timestamp (default: now).
    pub to: Option<DateTime<Utc>>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct VehiclePositionDto {
    pub recorded_at: DateTime<Utc>,
    pub vehicle_label: Option<String>,
    pub vehicle_license_plate: Option<String>,
    pub trip_id: Option<String>,
    pub service_date: Option<NaiveDate>,
    pub route_id: Option<String>,
    pub direction_id: Option<i16>,
    pub lat: f64,
    pub lon: f64,
    pub bearing: Option<f32>,
    pub speed_mps: Option<f32>,
    pub odometer: Option<f64>,
    pub current_stop_sequence: Option<i32>,
    pub stop_id: Option<String>,
    pub current_status: Option<i16>,
    pub congestion_level: Option<i16>,
    pub occupancy_status: Option<i16>,
    pub occupancy_percentage: Option<i16>,
}

/// `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/positions?from=...&to=...`
pub async fn vehicle_positions(
    State(state): State<AppState>,
    Path((slug, vehicle_id)): Path<(String, String)>,
    Query(q): Query<PositionsQuery>,
) -> Result<Json<Vec<VehiclePositionDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let to = q.to.unwrap_or_else(Utc::now);
    let from = q.from.unwrap_or_else(|| to - Duration::hours(6));
    let limit = q.limit.unwrap_or(2000).clamp(1, 10_000);

    if from > to {
        return Err(ApiError::BadRequest("'from' must be <= 'to'".into()));
    }

    let client = state.pg.get().await?;
    let rows = client
        .query(
            "SELECT recorded_at, vehicle_label, vehicle_license_plate,
                    trip_id, service_date, route_id, direction_id,
                    lat, lon, bearing, speed_mps, odometer,
                    current_stop_sequence, stop_id, current_status,
                    congestion_level, occupancy_status, occupancy_percentage
             FROM gtfs_history.vehicle_positions
             WHERE feed_id = $1
               AND vehicle_id = $2
               AND recorded_at BETWEEN $3 AND $4
             ORDER BY recorded_at ASC
             LIMIT $5",
            &[&feed.feed_id, &vehicle_id, &from, &to, &limit],
        )
        .await?;

    let points = rows
        .into_iter()
        .map(|r| VehiclePositionDto {
            recorded_at: r.get(0),
            vehicle_label: r.get(1),
            vehicle_license_plate: r.get(2),
            trip_id: r.get(3),
            service_date: r.get(4),
            route_id: r.get(5),
            direction_id: r.get(6),
            lat: r.get(7),
            lon: r.get(8),
            bearing: r.get(9),
            speed_mps: r.get(10),
            odometer: r.get(11),
            current_stop_sequence: r.get(12),
            stop_id: r.get(13),
            current_status: r.get(14),
            congestion_level: r.get(15),
            occupancy_status: r.get(16),
            occupancy_percentage: r.get(17),
        })
        .collect();

    Ok(Json(points))
}