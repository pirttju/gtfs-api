use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct DeparturesQuery {
    /// Service date (`YYYY-MM-DD`). Defaults to today in the feed's local timezone.
    pub date: Option<NaiveDate>,
    /// Start window in seconds since service-day midnight (for today/future static queries).
    pub from_sec: Option<i32>,
    /// End window in seconds since service-day midnight.
    pub to_sec: Option<i32>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct StopDepartureDto {
    pub service_date: NaiveDate,
    pub trip_id: String,
    pub stop_sequence: i32,
    pub route_id: Option<String>,
    pub route_short_name: Option<String>,
    pub route_type: Option<i16>,
    pub direction_id: Option<i16>,
    pub trip_headsign: Option<String>,
    pub block_id: Option<String>,
    pub scheduled_departure_sec: Option<i32>,
    pub scheduled_departure_at: Option<DateTime<Utc>>,
    pub actual_departure_at: Option<DateTime<Utc>>,
    pub departure_delay_sec: Option<i32>,
    pub trip_schedule_relationship: i16,
    pub stop_schedule_relationship: i16,
    pub vehicle_id: Option<String>,
    pub vehicle_label: Option<String>,
    pub vehicle_license_plate: Option<String>,
}

/// `GET /api/v1/feeds/{slug}/stops/{stop_id}/departures`
/// - For past dates (`date < local_today`): reads decoupled `gtfs_history` directly.
/// - For today/future dates: resolves `gtfs_static` (`calendar` + `calendar_dates`) merged with live `gtfs_history`.
pub async fn stop_departures(
    State(state): State<AppState>,
    Path((slug, stop_id)): Path<(String, String)>,
    Query(q): Query<DeparturesQuery>,
) -> Result<Json<Vec<StopDepartureDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let local_now = Utc::now().with_timezone(&feed.timezone);
    let local_today = local_now.date_naive();
    let service_date = q.date.unwrap_or(local_today);
    let limit = q.limit.unwrap_or(50).clamp(1, 300);

    let client = state.pg.get().await?;

    if service_date < local_today {
        // Past date: read entirely from decoupled history tables
        let rows = client
            .query(
                "SELECT ste.service_date, ste.trip_id, ste.stop_sequence,
                        te.route_id, te.route_short_name, te.route_type, te.direction_id,
                        te.trip_headsign, te.block_id,
                        ste.scheduled_departure_at, ste.actual_departure_at, ste.departure_delay_sec,
                        COALESCE(te.schedule_relationship, 0::int2), ste.schedule_relationship,
                        te.vehicle_id, te.vehicle_label, te.vehicle_license_plate
                 FROM gtfs_history.stop_time_executions ste
                 LEFT JOIN gtfs_history.trip_executions te
                   ON te.service_date = ste.service_date
                  AND te.feed_id = ste.feed_id
                  AND te.trip_id = ste.trip_id
                 WHERE ste.feed_id = $1
                   AND ste.service_date = $2
                   AND ste.stop_id = $3
                 ORDER BY COALESCE(ste.scheduled_departure_at, ste.actual_departure_at) ASC
                 LIMIT $4",
                &[&feed.feed_id, &service_date, &stop_id, &limit],
            )
            .await?;

        let items = rows
            .into_iter()
            .map(|r| StopDepartureDto {
                service_date: r.get(0),
                trip_id: r.get(1),
                stop_sequence: r.get(2),
                route_id: r.get(3),
                route_short_name: r.get(4),
                route_type: r.get(5),
                direction_id: r.get(6),
                trip_headsign: r.get(7),
                block_id: r.get(8),
                scheduled_departure_sec: None,
                scheduled_departure_at: r.get(9),
                actual_departure_at: r.get(10),
                departure_delay_sec: r.get(11),
                trip_schedule_relationship: r.get(12),
                stop_schedule_relationship: r.get(13),
                vehicle_id: r.get(14),
                vehicle_label: r.get(15),
                vehicle_license_plate: r.get(16),
            })
            .collect();

        return Ok(Json(items));
    }

    // Compute GTFS service-day midnight once ("noon minus 12 hours" handles DST accurately)
    let service_midnight = feed
        .timezone
        .from_local_datetime(&service_date.and_hms_opt(12, 0, 0).unwrap())
        .earliest()
        .unwrap()
        - Duration::hours(12);

    let default_from = if service_date == local_today {
        ((local_now - service_midnight).num_seconds() as i32 - 300).max(0) // Include 5m ago for delayed trips
    } else {
        0
    };

    let from_sec = q.from_sec.unwrap_or(default_from);
    let to_sec = q.to_sec.unwrap_or(from_sec + 6 * 3600);

    let rows = client
        .query(
            "WITH active_services AS (
                (
                    SELECT service_id
                    FROM gtfs_static.calendar
                    WHERE feed_id = $1
                      AND $2::date BETWEEN start_date AND end_date
                      AND CASE EXTRACT(ISODOW FROM $2::date)
                            WHEN 1 THEN monday
                            WHEN 2 THEN tuesday
                            WHEN 3 THEN wednesday
                            WHEN 4 THEN thursday
                            WHEN 5 THEN friday
                            WHEN 6 THEN saturday
                            WHEN 7 THEN sunday
                          END = TRUE
                    UNION
                    SELECT service_id
                    FROM gtfs_static.calendar_dates
                    WHERE feed_id = $1 AND service_date = $2::date AND exception_type = 1
                )
                EXCEPT
                SELECT service_id
                FROM gtfs_static.calendar_dates
                WHERE feed_id = $1 AND service_date = $2::date AND exception_type = 2
             )
             SELECT tk.key AS trip_id, st.stop_sequence,
                    r.route_id, r.route_short_name, r.route_type, t.direction_id,
                    COALESCE(st.stop_headsign, t.trip_headsign), t.block_id,
                    st.departure_sec,
                    ste.scheduled_departure_at, ste.actual_departure_at,
                    COALESCE(ste.departure_delay_sec, te.last_delay_sec),
                    COALESCE(te.schedule_relationship, 0::int2),
                    COALESCE(ste.schedule_relationship, 0::int2),
                    te.vehicle_id, te.vehicle_label, te.vehicle_license_plate
             FROM gtfs_static.stop_times st
             JOIN gtfs_static.trips t
               ON t.feed_id = st.feed_id AND t.trip_id = st.trip_id
             JOIN active_services s
               ON s.service_id = t.service_id
             JOIN gtfs_static.routes r
               ON r.feed_id = t.feed_id AND r.route_id = t.route_id
             CROSS JOIN LATERAL (
                SELECT CASE
                    WHEN $7::bool AND t.start_time_sec IS NOT NULL
                    THEN t.route_id || ':' || COALESCE(t.direction_id, -1) || ':' || t.start_time_sec
                    ELSE st.trip_id
                END AS key
             ) tk
             LEFT JOIN gtfs_history.trip_executions te
               ON te.service_date = $2::date AND te.feed_id = st.feed_id AND te.trip_id = tk.key
             LEFT JOIN gtfs_history.stop_time_executions ste
               ON ste.service_date = $2::date AND ste.feed_id = st.feed_id
              AND ste.trip_id = tk.key AND ste.stop_sequence = st.stop_sequence
             WHERE st.feed_id = $1
               AND st.stop_id = $3
               AND st.departure_sec BETWEEN $4 AND $5
             ORDER BY st.departure_sec ASC
             LIMIT $6",
            &[
                &feed.feed_id,
                &service_date,
                &stop_id,
                &from_sec,
                &to_sec,
                &limit,
                &feed.is_composite_trip_key,
            ],
        )
        .await?;

    let items = rows
        .into_iter()
        .map(|r| {
            let scheduled_departure_sec: Option<i32> = r.get(8);
            let scheduled_departure_at: Option<DateTime<Utc>> = r
                .get::<_, Option<DateTime<Utc>>>(9)
                .or_else(|| {
                    scheduled_departure_sec.map(|sec| {
                        (service_midnight + Duration::seconds(sec as i64)).with_timezone(&Utc)
                    })
                });

            let departure_delay_sec: Option<i32> = r.get(11);
            let actual_departure_at: Option<DateTime<Utc>> = r
                .get::<_, Option<DateTime<Utc>>>(10)
                .or_else(|| match (scheduled_departure_at, departure_delay_sec) {
                    (Some(sched), Some(delay)) => Some(sched + Duration::seconds(delay as i64)),
                    _ => None,
                });

            StopDepartureDto {
                service_date,
                trip_id: r.get(0),
                stop_sequence: r.get(1),
                route_id: r.get(2),
                route_short_name: r.get(3),
                route_type: r.get(4),
                direction_id: r.get(5),
                trip_headsign: r.get(6),
                block_id: r.get(7),
                scheduled_departure_sec,
                scheduled_departure_at,
                actual_departure_at,
                departure_delay_sec,
                trip_schedule_relationship: r.get(12),
                stop_schedule_relationship: r.get(13),
                vehicle_id: r.get(14),
                vehicle_label: r.get(15),
                vehicle_license_plate: r.get(16),
            }
        })
        .collect();

    Ok(Json(items))
}

#[derive(Deserialize)]
pub struct TripDetailQuery {
    pub include_positions: Option<bool>,
}

#[derive(Serialize)]
pub struct TripExecutionSummary {
    pub service_date: NaiveDate,
    pub trip_id: String,
    pub route_id: Option<String>,
    pub route_short_name: Option<String>,
    pub route_type: Option<i16>,
    pub direction_id: Option<i16>,
    pub trip_headsign: Option<String>,
    pub block_id: Option<String>,
    pub scheduled_start_at: Option<DateTime<Utc>>,
    pub scheduled_end_at: Option<DateTime<Utc>>,
    pub schedule_relationship: i16,
    pub vehicle_id: Option<String>,
    pub vehicle_label: Option<String>,
    pub vehicle_license_plate: Option<String>,
    pub last_delay_sec: Option<i32>,
    pub last_rt_update_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct StopTimeExecutionDto {
    pub stop_sequence: i32,
    pub stop_id: String,
    pub scheduled_arrival_at: Option<DateTime<Utc>>,
    pub scheduled_departure_at: Option<DateTime<Utc>>,
    pub actual_arrival_at: Option<DateTime<Utc>>,
    pub arrival_delay_sec: Option<i32>,
    pub actual_departure_at: Option<DateTime<Utc>>,
    pub departure_delay_sec: Option<i32>,
    pub schedule_relationship: i16,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct TripPositionPoint {
    pub recorded_at: DateTime<Utc>,
    pub vehicle_id: String,
    pub lat: f64,
    pub lon: f64,
    pub bearing: Option<f32>,
    pub speed_mps: Option<f32>,
    pub current_stop_sequence: Option<i32>,
    pub current_status: Option<i16>,
    pub occupancy_status: Option<i16>,
}

#[derive(Serialize)]
pub struct TripExecutionDetail {
    pub trip: TripExecutionSummary,
    pub stops: Vec<StopTimeExecutionDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub positions: Option<Vec<TripPositionPoint>>,
}

/// `GET /api/v1/feeds/{slug}/trips/{service_date}/{trip_id}?include_positions=true`
pub async fn trip_execution_detail(
    State(state): State<AppState>,
    Path((slug, service_date, trip_id)): Path<(String, NaiveDate, String)>,
    Query(q): Query<TripDetailQuery>,
) -> Result<Json<TripExecutionDetail>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;

    let trip_row = client
        .query_opt(
            "SELECT service_date, trip_id, route_id, route_short_name, route_type,
                    direction_id, trip_headsign, block_id,
                    scheduled_start_at, scheduled_end_at, schedule_relationship,
                    vehicle_id, vehicle_label, vehicle_license_plate,
                    last_delay_sec, last_rt_update_at
             FROM gtfs_history.trip_executions
             WHERE service_date = $1 AND feed_id = $2 AND trip_id = $3",
            &[&service_date, &feed.feed_id, &trip_id],
        )
        .await?
        .ok_or_else(|| {
            ApiError::NotFound(format!(
                "Trip execution '{trip_id}' on {service_date} not found in '{slug}'"
            ))
        })?;

    let trip = map_trip_summary(&trip_row);

    let stop_rows = client
        .query(
            "SELECT stop_sequence, stop_id,
                    scheduled_arrival_at, scheduled_departure_at,
                    actual_arrival_at, arrival_delay_sec,
                    actual_departure_at, departure_delay_sec,
                    schedule_relationship, updated_at
             FROM gtfs_history.stop_time_executions
             WHERE service_date = $1 AND feed_id = $2 AND trip_id = $3
             ORDER BY stop_sequence ASC",
            &[&service_date, &feed.feed_id, &trip_id],
        )
        .await?;

    let stops = stop_rows
        .into_iter()
        .map(|r| StopTimeExecutionDto {
            stop_sequence: r.get(0),
            stop_id: r.get(1),
            scheduled_arrival_at: r.get(2),
            scheduled_departure_at: r.get(3),
            actual_arrival_at: r.get(4),
            arrival_delay_sec: r.get(5),
            actual_departure_at: r.get(6),
            departure_delay_sec: r.get(7),
            schedule_relationship: r.get(8),
            updated_at: r.get(9),
        })
        .collect();

    let positions = if q.include_positions.unwrap_or(false) {
        let pos_rows = client
            .query(
                "SELECT recorded_at, vehicle_id, lat, lon, bearing, speed_mps,
                        current_stop_sequence, current_status, occupancy_status
                 FROM gtfs_history.vehicle_positions
                 WHERE feed_id = $1 AND service_date = $2 AND trip_id = $3
                 ORDER BY recorded_at ASC
                 LIMIT 5000",
                &[&feed.feed_id, &service_date, &trip_id],
            )
            .await?;

        Some(
            pos_rows
                .into_iter()
                .map(|r| TripPositionPoint {
                    recorded_at: r.get(0),
                    vehicle_id: r.get(1),
                    lat: r.get(2),
                    lon: r.get(3),
                    bearing: r.get(4),
                    speed_mps: r.get(5),
                    current_stop_sequence: r.get(6),
                    current_status: r.get(7),
                    occupancy_status: r.get(8),
                })
                .collect(),
        )
    } else {
        None
    };

    Ok(Json(TripExecutionDetail {
        trip,
        stops,
        positions,
    }))
}

/// `GET /api/v1/feeds/{slug}/blocks/{service_date}/{block_id}`
pub async fn block_executions(
    State(state): State<AppState>,
    Path((slug, service_date, block_id)): Path<(String, NaiveDate, String)>,
) -> Result<Json<Vec<TripExecutionSummary>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;

    let rows = client
        .query(
            "SELECT service_date, trip_id, route_id, route_short_name, route_type,
                    direction_id, trip_headsign, block_id,
                    scheduled_start_at, scheduled_end_at, schedule_relationship,
                    vehicle_id, vehicle_label, vehicle_license_plate,
                    last_delay_sec, last_rt_update_at
             FROM gtfs_history.trip_executions
             WHERE service_date = $1 AND feed_id = $2 AND block_id = $3
             ORDER BY scheduled_start_at ASC NULLS LAST, trip_id ASC",
            &[&service_date, &feed.feed_id, &block_id],
        )
        .await?;

    Ok(Json(rows.iter().map(map_trip_summary).collect()))
}

#[derive(Deserialize)]
pub struct DateRangeQuery {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

#[derive(Serialize)]
pub struct RoutePunctualityDto {
    pub route_id: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub total_stop_observations: i64,
    pub early_count: i64,   // delay < -60s
    pub on_time_count: i64, // -60s <= delay <= 180s
    pub late_count: i64,    // delay > 180s
    pub canceled_trips: i64,
    pub avg_delay_sec: Option<f64>,
    pub p50_delay_sec: Option<f64>,
    pub p95_delay_sec: Option<f64>,
}

/// `GET /api/v1/feeds/{slug}/routes/{route_id}/punctuality?from=YYYY-MM-DD&to=YYYY-MM-DD`
pub async fn route_punctuality(
    State(state): State<AppState>,
    Path((slug, route_id)): Path<(String, String)>,
    Query(q): Query<DateRangeQuery>,
) -> Result<Json<RoutePunctualityDto>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let today = Utc::now().with_timezone(&feed.timezone).date_naive();
    let to = q.to.unwrap_or(today);
    let from = q.from.unwrap_or_else(|| to - Duration::days(7));

    let client = state.pg.get().await?;

    let row = client
        .query_one(
            "WITH obs AS (
                SELECT COALESCE(ste.departure_delay_sec, ste.arrival_delay_sec) AS delay_sec
                FROM gtfs_history.stop_time_executions ste
                JOIN gtfs_history.trip_executions te
                  ON te.service_date = ste.service_date
                 AND te.feed_id = ste.feed_id
                 AND te.trip_id = ste.trip_id
                WHERE te.feed_id = $1
                  AND te.route_id = $2
                  AND te.service_date BETWEEN $3 AND $4
                  AND COALESCE(ste.departure_delay_sec, ste.arrival_delay_sec) IS NOT NULL
             )
             SELECT
                COUNT(*)::bigint AS total,
                COUNT(*) FILTER (WHERE delay_sec < -60)::bigint AS early_cnt,
                COUNT(*) FILTER (WHERE delay_sec BETWEEN -60 AND 180)::bigint AS on_time_cnt,
                COUNT(*) FILTER (WHERE delay_sec > 180)::bigint AS late_cnt,
                AVG(delay_sec)::float8 AS avg_delay,
                PERCENTILE_CONT(0.50) WITHIN GROUP (ORDER BY delay_sec)::float8 AS p50,
                PERCENTILE_CONT(0.95) WITHIN GROUP (ORDER BY delay_sec)::float8 AS p95
             FROM obs",
            &[&feed.feed_id, &route_id, &from, &to],
        )
        .await?;

    let canceled_trips: i64 = client
        .query_one(
            "SELECT COUNT(*)::bigint
             FROM gtfs_history.trip_executions
             WHERE feed_id = $1
               AND route_id = $2
               AND service_date BETWEEN $3 AND $4
               AND schedule_relationship = 3",
            &[&feed.feed_id, &route_id, &from, &to],
        )
        .await?
        .get(0);

    Ok(Json(RoutePunctualityDto {
        route_id,
        from,
        to,
        total_stop_observations: row.get(0),
        early_count: row.get(1),
        on_time_count: row.get(2),
        late_count: row.get(3),
        canceled_trips,
        avg_delay_sec: row.get(4),
        p50_delay_sec: row.get(5),
        p95_delay_sec: row.get(6),
    }))
}

pub(crate) fn map_trip_summary(r: &tokio_postgres::Row) -> TripExecutionSummary {
    TripExecutionSummary {
        service_date: r.get(0),
        trip_id: r.get(1),
        route_id: r.get(2),
        route_short_name: r.get(3),
        route_type: r.get(4),
        direction_id: r.get(5),
        trip_headsign: r.get(6),
        block_id: r.get(7),
        scheduled_start_at: r.get(8),
        scheduled_end_at: r.get(9),
        schedule_relationship: r.get(10),
        vehicle_id: r.get(11),
        vehicle_label: r.get(12),
        vehicle_license_plate: r.get(13),
        last_delay_sec: r.get(14),
        last_rt_update_at: r.get(15),
    }
}