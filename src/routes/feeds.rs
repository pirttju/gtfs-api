use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Serialize)]
pub struct FeedSummary {
    pub feed_id: i16,
    pub slug: String,
    pub city: String,
    pub timezone: String,
    pub is_active: bool,
    pub has_trip_updates: bool,
    pub has_vehicle_positions: bool,
    pub has_alerts: bool,
    pub static_last_synced: Option<DateTime<Utc>>,
    pub static_valid_from: Option<NaiveDate>,
    pub static_valid_until: Option<NaiveDate>,
}

/// `GET /api/v1/feeds`
pub async fn list_feeds(State(state): State<AppState>) -> Result<Json<Vec<FeedSummary>>, ApiError> {
    let client = state.pg.get().await?;
    let rows = client
        .query(
            "SELECT feed_id, slug, city, timezone, is_active,
                    trip_updates_url IS NOT NULL,
                    vehicle_pos_url IS NOT NULL,
                    alerts_url IS NOT NULL,
                    static_last_synced, static_valid_from, static_valid_until
             FROM meta.feeds
             ORDER BY feed_id",
            &[],
        )
        .await?;

    let feeds = rows
        .into_iter()
        .map(|r| FeedSummary {
            feed_id: r.get(0),
            slug: r.get(1),
            city: r.get(2),
            timezone: r.get(3),
            is_active: r.get(4),
            has_trip_updates: r.get(5),
            has_vehicle_positions: r.get(6),
            has_alerts: r.get(7),
            static_last_synced: r.get(8),
            static_valid_from: r.get(9),
            static_valid_until: r.get(10),
        })
        .collect();

    Ok(Json(feeds))
}

#[derive(Serialize)]
pub struct RouteDto {
    pub route_id: String,
    pub agency_id: Option<String>,
    pub route_short_name: Option<String>,
    pub route_long_name: Option<String>,
    pub route_type: i16,
    pub route_color: Option<String>,
    pub route_text_color: Option<String>,
}

/// `GET /api/v1/feeds/{slug}/routes`
pub async fn list_routes(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<Vec<RouteDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;
    let rows = client
        .query(
            "SELECT route_id, agency_id, route_short_name, route_long_name,
                    route_type, route_color, route_text_color
             FROM gtfs_static.routes
             WHERE feed_id = $1
             ORDER BY route_type, route_short_name, route_id",
            &[&feed.feed_id],
        )
        .await?;

    let routes = rows
        .into_iter()
        .map(|r| RouteDto {
            route_id: r.get(0),
            agency_id: r.get(1),
            route_short_name: r.get(2),
            route_long_name: r.get(3),
            route_type: r.get(4),
            route_color: r.get(5),
            route_text_color: r.get(6),
        })
        .collect();

    Ok(Json(routes))
}

#[derive(Serialize)]
pub struct RouteStopDto {
    pub stop_sequence: i32,
    pub stop_id: String,
    pub stop_code: Option<String>,
    pub stop_name: String,
    pub platform_code: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Serialize)]
pub struct GeoJsonLineString {
    #[serde(rename = "type")]
    pub geom_type: &'static str,
    pub coordinates: Vec<[f64; 2]>, // [lon, lat]
}

#[derive(Serialize)]
pub struct RouteDirectionDto {
    pub direction_id: Option<i16>,
    pub headsign: Option<String>,
    pub shape_id: Option<String>,
    pub shape: Option<GeoJsonLineString>,
    pub stops: Vec<RouteStopDto>,
}

#[derive(Serialize)]
pub struct RouteDetailDto {
    pub route: RouteDto,
    pub directions: Vec<RouteDirectionDto>,
}

/// `GET /api/v1/feeds/{slug}/routes/{route_id}`
/// Returns route metadata, ordered stops per direction, and GeoJSON LineString shapes (when available).
pub async fn get_route(
    State(state): State<AppState>,
    Path((slug, route_id)): Path<(String, String)>,
) -> Result<Json<RouteDetailDto>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;

    // 1. Fetch route metadata
    let route_row = client
        .query_opt(
            "SELECT route_id, agency_id, route_short_name, route_long_name,
                    route_type, route_color, route_text_color
             FROM gtfs_static.routes
             WHERE feed_id = $1 AND route_id = $2",
            &[&feed.feed_id, &route_id],
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Route '{route_id}' not found in '{slug}'")))?;

    let route = RouteDto {
        route_id: route_row.get(0),
        agency_id: route_row.get(1),
        route_short_name: route_row.get(2),
        route_long_name: route_row.get(3),
        route_type: route_row.get(4),
        route_color: route_row.get(5),
        route_text_color: route_row.get(6),
    };

    // 2. Pick the canonical representative trip per direction_id
    let rep_rows = client
        .query(
            "WITH variant_groups AS (
                SELECT direction_id,
                       shape_id,
                       trip_headsign,
                       COUNT(*) AS trip_count,
                       MIN(trip_id) AS sample_trip_id
                FROM gtfs_static.trips
                WHERE feed_id = $1 AND route_id = $2
                GROUP BY direction_id, shape_id, trip_headsign
             ),
             scored AS (
                SELECT vg.direction_id,
                       vg.shape_id,
                       vg.trip_headsign,
                       vg.trip_count,
                       vg.sample_trip_id,
                       (
                           SELECT COUNT(*)
                           FROM gtfs_static.stop_times st
                           WHERE st.feed_id = $1 AND st.trip_id = vg.sample_trip_id
                       ) AS stop_count
                FROM variant_groups vg
             )
             SELECT DISTINCT ON (COALESCE(direction_id, -1))
                    direction_id, shape_id, trip_headsign, sample_trip_id
             FROM scored
             ORDER BY COALESCE(direction_id, -1),
                      (shape_id IS NOT NULL) DESC,
                      trip_count DESC,
                      stop_count DESC",
            &[&feed.feed_id, &route_id],
        )
        .await?;

    if rep_rows.is_empty() {
        return Ok(Json(RouteDetailDto {
            route,
            directions: Vec::new(),
        }));
    }

    struct RepTrip {
        direction_id: Option<i16>,
        shape_id: Option<String>,
        headsign: Option<String>,
        trip_id: String,
    }

    let reps: Vec<RepTrip> = rep_rows
        .into_iter()
        .map(|r| RepTrip {
            direction_id: r.get(0),
            shape_id: r.get(1),
            headsign: r.get(2),
            trip_id: r.get(3),
        })
        .collect();

    // 3. Batch-fetch ordered stops for the representative trip(s)
    let trip_ids: Vec<&str> = reps.iter().map(|r| r.trip_id.as_str()).collect();
    let stop_rows = client
        .query(
            "SELECT st.trip_id, st.stop_sequence,
                    s.stop_id, s.stop_code, s.stop_name, s.platform_code,
                    ST_Y(s.geom::geometry) AS lat, ST_X(s.geom::geometry) AS lon
             FROM gtfs_static.stop_times st
             JOIN gtfs_static.stops s
               ON s.feed_id = st.feed_id AND s.stop_id = st.stop_id
             WHERE st.feed_id = $1 AND st.trip_id = ANY($2)
             ORDER BY st.trip_id, st.stop_sequence ASC",
            &[&feed.feed_id, &trip_ids],
        )
        .await?;

    let mut stops_by_trip: HashMap<String, Vec<RouteStopDto>> = HashMap::new();
    for r in stop_rows {
        let tid: String = r.get(0);
        stops_by_trip.entry(tid).or_default().push(RouteStopDto {
            stop_sequence: r.get(1),
            stop_id: r.get(2),
            stop_code: r.get(3),
            stop_name: r.get(4),
            platform_code: r.get(5),
            lat: r.get(6),
            lon: r.get(7),
        });
    }

    // 4. Batch-fetch shape points (only if any representative trip has a shape_id)
    let mut shape_ids: Vec<&str> = reps
        .iter()
        .filter_map(|r| r.shape_id.as_deref())
        .filter(|s| !s.is_empty())
        .collect();
    shape_ids.sort_unstable();
    shape_ids.dedup();

    let mut coords_by_shape: HashMap<String, Vec<[f64; 2]>> = HashMap::new();
    if !shape_ids.is_empty() {
        let shape_rows = client
            .query(
                "SELECT shape_id, shape_pt_lon, shape_pt_lat
                 FROM gtfs_static.shapes
                 WHERE feed_id = $1 AND shape_id = ANY($2)
                 ORDER BY shape_id, shape_pt_sequence ASC",
                &[&feed.feed_id, &shape_ids],
            )
            .await?;

        for r in shape_rows {
            let sid: String = r.get(0);
            let lon: f64 = r.get(1);
            let lat: f64 = r.get(2);
            coords_by_shape.entry(sid).or_default().push([lon, lat]);
        }
    }

    // 5. Assemble response per direction (falling back to shape: null if unavailable)
    let directions = reps
        .into_iter()
        .map(|rep| {
            let shape = rep
                .shape_id
                .as_deref()
                .and_then(|sid| coords_by_shape.get(sid))
                .filter(|pts| pts.len() >= 2)
                .map(|pts| GeoJsonLineString {
                    geom_type: "LineString",
                    coordinates: pts.clone(),
                });

            let stops = stops_by_trip.remove(&rep.trip_id).unwrap_or_default();

            RouteDirectionDto {
                direction_id: rep.direction_id,
                headsign: rep.headsign,
                shape_id: rep.shape_id,
                shape,
                stops,
            }
        })
        .collect();

    Ok(Json(RouteDetailDto { route, directions }))
}

#[derive(Deserialize)]
pub struct StopsQuery {
    pub q: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub radius_m: Option<f64>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct StopDto {
    pub stop_id: String,
    pub stop_code: Option<String>,
    pub stop_name: String,
    pub platform_code: Option<String>,
    pub location_type: i16,
    pub parent_station: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_m: Option<f64>,
}

/// `GET /api/v1/feeds/{slug}/stops?q=...` or `?lat=...&lon=...&radius_m=500`
pub async fn search_stops(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<StopsQuery>,
) -> Result<Json<Vec<StopDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);

    let rows = if let (Some(lat), Some(lon)) = (q.lat, q.lon) {
        let radius = q.radius_m.unwrap_or(500.0).clamp(10.0, 25_000.0);
        client
            .query(
                "SELECT stop_id, stop_code, stop_name, platform_code, location_type, parent_station,
                        ST_Y(geom::geometry) AS lat, ST_X(geom::geometry) AS lon,
                        ST_Distance(geom, ST_SetSRID(ST_MakePoint($2, $3), 4326)::geography) AS dist_m
                 FROM gtfs_static.stops
                 WHERE feed_id = $1
                   AND geom IS NOT NULL
                   AND ST_DWithin(geom, ST_SetSRID(ST_MakePoint($2, $3), 4326)::geography, $4)
                 ORDER BY dist_m ASC
                 LIMIT $5",
                &[&feed.feed_id, &lon, &lat, &radius, &limit],
            )
            .await?
    } else if let Some(term) = q.q.as_deref().filter(|s| !s.trim().is_empty()) {
        let pattern = format!("%{}%", term.trim());
        client
            .query(
                "SELECT stop_id, stop_code, stop_name, platform_code, location_type, parent_station,
                        ST_Y(geom::geometry) AS lat, ST_X(geom::geometry) AS lon,
                        NULL::float8 AS dist_m
                 FROM gtfs_static.stops
                 WHERE feed_id = $1
                   AND (stop_name ILIKE $2 OR stop_code ILIKE $2 OR stop_id ILIKE $2)
                 ORDER BY stop_name ASC
                 LIMIT $3",
                &[&feed.feed_id, &pattern, &limit],
            )
            .await?
    } else {
        return Err(ApiError::BadRequest(
            "Provide either '?q=...' or '?lat=...&lon=...'".into(),
        ));
    };

    let stops = rows
        .into_iter()
        .map(|r| StopDto {
            stop_id: r.get(0),
            stop_code: r.get(1),
            stop_name: r.get(2),
            platform_code: r.get(3),
            location_type: r.get(4),
            parent_station: r.get(5),
            lat: r.get(6),
            lon: r.get(7),
            distance_m: r.get(8),
        })
        .collect();

    Ok(Json(stops))
}

#[derive(Deserialize)]
pub struct AllStopsQuery {
    /// 1-based page number (default: 1)
    pub page: Option<i64>,
    /// Stops per page (default: 1000, max: 5000)
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct PaginatedStopsDto {
    pub page: i64,
    pub limit: i64,
    pub total: i64,
    pub total_pages: i64,
    pub has_more: bool,
    pub stops: Vec<StopDto>,
}

/// `GET /api/v1/feeds/{slug}/stops/all?page=1&limit=1000`
pub async fn list_all_stops(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<AllStopsQuery>,
) -> Result<Json<PaginatedStopsDto>, ApiError> {
    let page = q.page.unwrap_or(1);
    if page < 1 {
        return Err(ApiError::BadRequest("'page' must be >= 1".into()));
    }

    let limit = q.limit.unwrap_or(1000).clamp(1, 5000);
    let offset = (page - 1).saturating_mul(limit);

    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;

    let total: i64 = client
        .query_one(
            "SELECT COUNT(*)::bigint FROM gtfs_static.stops WHERE feed_id = $1",
            &[&feed.feed_id],
        )
        .await?
        .get(0);

    let rows = client
        .query(
            "SELECT stop_id, stop_code, stop_name, platform_code, location_type, parent_station,
                    ST_Y(geom::geometry) AS lat, ST_X(geom::geometry) AS lon
             FROM gtfs_static.stops
             WHERE feed_id = $1
             ORDER BY stop_id ASC
             LIMIT $2 OFFSET $3",
            &[&feed.feed_id, &limit, &offset],
        )
        .await?;

    let stops: Vec<StopDto> = rows
        .into_iter()
        .map(|r| StopDto {
            stop_id: r.get(0),
            stop_code: r.get(1),
            stop_name: r.get(2),
            platform_code: r.get(3),
            location_type: r.get(4),
            parent_station: r.get(5),
            lat: r.get(6),
            lon: r.get(7),
            distance_m: None,
        })
        .collect();

    let total_pages = if total == 0 {
        0
    } else {
        (total + limit - 1) / limit
    };
    let has_more = offset.saturating_add(stops.len() as i64) < total;

    Ok(Json(PaginatedStopsDto {
        page,
        limit,
        total,
        total_pages,
        has_more,
        stops,
    }))
}

/// `GET /api/v1/feeds/{slug}/stops/{stop_id}`
pub async fn get_stop(
    State(state): State<AppState>,
    Path((slug, stop_id)): Path<(String, String)>,
) -> Result<Json<StopDto>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;

    let row = client
        .query_opt(
            "SELECT stop_id, stop_code, stop_name, platform_code, location_type, parent_station,
                    ST_Y(geom::geometry) AS lat, ST_X(geom::geometry) AS lon
             FROM gtfs_static.stops
             WHERE feed_id = $1 AND stop_id = $2",
            &[&feed.feed_id, &stop_id],
        )
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Stop '{stop_id}' not found in '{slug}'")))?;

    Ok(Json(StopDto {
        stop_id: row.get(0),
        stop_code: row.get(1),
        stop_name: row.get(2),
        platform_code: row.get(3),
        location_type: row.get(4),
        parent_station: row.get(5),
        lat: row.get(6),
        lon: row.get(7),
        distance_m: None,
    }))
}

#[derive(Deserialize)]
pub struct AlertsQuery {
    pub active_only: Option<bool>,
    pub route_id: Option<String>,
    pub stop_id: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Serialize)]
pub struct ServiceAlertDto {
    pub alert_id: String,
    pub is_active: bool,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub cause: Option<i16>,
    pub effect: Option<i16>,
    pub severity_level: Option<i16>,
    pub active_periods: Value,
    pub informed_entities: Value,
    pub header_text: Option<Value>,
    pub description_text: Option<Value>,
    pub url: Option<Value>,
}

/// `GET /api/v1/feeds/{slug}/alerts?active_only=true&route_id=...&stop_id=...`
pub async fn list_alerts(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<Vec<ServiceAlertDto>>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let client = state.pg.get().await?;
    let active_only = q.active_only.unwrap_or(true);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);

    let rows = client
        .query(
            "SELECT alert_id, is_active, first_seen_at, last_seen_at, ended_at,
                    cause, effect, severity_level,
                    active_periods, informed_entities, header_text, description_text, url
             FROM gtfs_history.service_alerts
             WHERE feed_id = $1
               AND ($2::bool = FALSE OR is_active = TRUE)
               AND ($3::text IS NULL OR informed_entities @> jsonb_build_array(jsonb_build_object('route_id', $3::text)))
               AND ($4::text IS NULL OR informed_entities @> jsonb_build_array(jsonb_build_object('stop_id', $4::text)))
             ORDER BY is_active DESC, last_seen_at DESC
             LIMIT $5",
            &[&feed.feed_id, &active_only, &q.route_id, &q.stop_id, &limit],
        )
        .await?;

    let alerts = rows
        .into_iter()
        .map(|r| ServiceAlertDto {
            alert_id: r.get(0),
            is_active: r.get(1),
            first_seen_at: r.get(2),
            last_seen_at: r.get(3),
            ended_at: r.get(4),
            cause: r.get(5),
            effect: r.get(6),
            severity_level: r.get(7),
            active_periods: r.get(8),
            informed_entities: r.get(9),
            header_text: r.get(10),
            description_text: r.get(11),
            url: r.get(12),
        })
        .collect();

    Ok(Json(alerts))
}