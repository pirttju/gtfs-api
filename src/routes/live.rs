use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct LiveVehiclesQuery {
    /// Bounding box: `min_lat,min_lon,max_lat,max_lon`. If omitted, scans all live vehicles up to `limit`.
    pub bbox: Option<String>,
    /// Optional filter to a single city by `feed_id`.
    pub feed_id: Option<i16>,
    /// Optional GTFS `route_type` filter (e.g., 0=tram, 1=metro, 2=rail, 3=bus).
    pub route_type: Option<i16>,
    /// Max vehicles to return (default 2000, max 5000).
    pub limit: Option<usize>,
}

/// `GET /api/v1/vehicles/live` — Live GeoJSON FeatureCollection across ALL cities (or filtered).
pub async fn live_vehicles(
    State(state): State<AppState>,
    Query(q): Query<LiveVehiclesQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut conn = state
        .tile38
        .clone()
        .ok_or_else(|| ApiError::ServiceUnavailable("Tile38 live cache is not enabled".into()))?;

    let limit = q.limit.unwrap_or(2000).clamp(1, 5000);

    let mut cmd = if q.bbox.is_some() {
        redis::cmd("WITHIN")
    } else {
        redis::cmd("SCAN")
    };

    cmd.arg("vehicles");

    if let Some(fid) = q.feed_id {
        cmd.arg("WHERE").arg("feed_id").arg(fid).arg(fid);
    }
    if let Some(rt) = q.route_type {
        cmd.arg("WHERE").arg("route_type").arg(rt).arg(rt);
    }

    cmd.arg("NOFIELDS").arg("LIMIT").arg(limit);

    if let Some(bbox_str) = &q.bbox {
        let (min_lat, min_lon, max_lat, max_lon) = parse_bbox(bbox_str)?;
        cmd.arg("BOUNDS")
            .arg(min_lat)
            .arg(min_lon)
            .arg(max_lat)
            .arg(max_lon);
    }

    let (_cursor, items): (u64, Vec<(String, String)>) = cmd.query_async(&mut conn).await?;

    let mut features = Vec::with_capacity(items.len());
    for (_key, geojson_str) in items {
        if let Ok(val) = serde_json::from_str::<Value>(&geojson_str) {
            features.push(val);
        }
    }

    Ok(Json(json!({
        "type": "FeatureCollection",
        "count": features.len(),
        "features": features
    })))
}

/// `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/live` — Instant single-vehicle lookup in Tile38.
pub async fn live_vehicle_by_id(
    State(state): State<AppState>,
    Path((slug, vehicle_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let feed = state.resolve_feed(&slug).await?;
    let mut conn = state
        .tile38
        .clone()
        .ok_or_else(|| ApiError::ServiceUnavailable("Tile38 live cache is not enabled".into()))?;

    let key = format!("{}:{vehicle_id}", feed.feed_id);
    let raw: Option<String> = redis::cmd("GET")
        .arg("vehicles")
        .arg(&key)
        .query_async(&mut conn)
        .await?;

    let Some(geojson_str) = raw else {
        return Err(ApiError::NotFound(format!(
            "Vehicle '{vehicle_id}' is not currently active in '{slug}'"
        )));
    };

    let feature: Value = serde_json::from_str(&geojson_str)?;
    Ok(Json(feature))
}

fn parse_bbox(s: &str) -> Result<(f64, f64, f64, f64), ApiError> {
    let parts: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::BadRequest("bbox must be 'min_lat,min_lon,max_lat,max_lon'".into()))?;

    if parts.len() != 4 {
        return Err(ApiError::BadRequest(
            "bbox must contain exactly 4 comma-separated floats".into(),
        ));
    }
    let (min_lat, min_lon, max_lat, max_lon) = (parts[0], parts[1], parts[2], parts[3]);
    if min_lat > max_lat || min_lon > max_lon {
        return Err(ApiError::BadRequest(
            "bbox min coordinates must be <= max coordinates".into(),
        ));
    }
    Ok((min_lat, min_lon, max_lat, max_lon))
}