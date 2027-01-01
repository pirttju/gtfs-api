# gtfs-api

A fast Rust REST API serving GTFS static timetables, trip/vehicle history and punctuality from PostgreSQL + PostGIS, and live vehicle maps from Tile38.

## Prerequisites

- **Rust** 1.80+
- **PostgreSQL 16+ / PostGIS** initialized and populated by `gtfs-static-importer` and `gtfs-rt-ingestor`
- **Tile38** _(optional; required for `/live` vehicle endpoints)_

## Run

```bash
cargo build --release

DATABASE_URL="postgres://postgres:postgres@localhost:5432/gtfs" \
TILE38_URL="redis://127.0.0.1:9851" \
BIND_ADDR="0.0.0.0:3000" \
RUST_LOG="gtfs_api=info,tower_http=info" \
./target/release/gtfs-api
```

Press `Ctrl+C` (or send `SIGTERM`) for graceful shutdown.

## Configuration

| Environment Variable | Default                                            | Description                                                                          |
| :------------------- | :------------------------------------------------- | :----------------------------------------------------------------------------------- |
| `DATABASE_URL`       | `postgres://postgres:postgres@localhost:5432/gtfs` | PostgreSQL connection string                                                         |
| `TILE38_URL`         | _(disabled)_                                       | Tile38 URL (e.g., `redis://127.0.0.1:9851`); `/live` endpoints return `503` if unset |
| `BIND_ADDR`          | `0.0.0.0:3000`                                     | Listen address (`ip:port`)                                                           |
| `RUST_LOG`           | `gtfs_api=info,tower_http=info`                    | Tracing log filter                                                                   |

## Endpoints

### Health & Feeds

| Method & Path       | Description                                |
| :------------------ | :----------------------------------------- |
| `GET /health`       | Health check (`ok`)                        |
| `GET /api/v1/feeds` | List configured city feeds and sync status |

### Live Vehicles

| Method & Path                                         | Query Params                             | Description                                                    |
| :---------------------------------------------------- | :--------------------------------------- | :------------------------------------------------------------- |
| `GET /api/v1/vehicles/live`                           | `bbox`, `feed_id`, `route_type`, `limit` | GeoJSON `FeatureCollection` of all (or filtered) live vehicles |
| `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/live` | —                                        | Single active vehicle GeoJSON `Feature`                        |

### Static Reference & Service Alerts

| Method & Path                        | Query Params                                                     | Description                                    |
| :----------------------------------- | :--------------------------------------------------------------- | :--------------------------------------------- |
| `GET /api/v1/feeds/{slug}/routes`    | —                                                                | All routes for a city                          |
| `GET /api/v1/feeds/{slug}/stops`     | `q` **or** `lat`, `lon`, `radius_m`, `limit`                     | Text search or PostGIS radius search for stops |
| `GET /api/v1/feeds/{slug}/stops/all` | `page` _(default `1`)_, `limit` _(default `1000`, max `5000`)_   | Paginated list of all stops                    |
| `GET /api/v1/feeds/{slug}/alerts`    | `active_only` _(default `true`)_, `route_id`, `stop_id`, `limit` | Active or historical service alerts            |

### Departures, Past Trips & Punctuality

| Method & Path                                               | Query Params                            | Description                                                                                |
| :---------------------------------------------------------- | :-------------------------------------- | :----------------------------------------------------------------------------------------- |
| `GET /api/v1/feeds/{slug}/stops/{stop_id}/departures`       | `date`, `from_sec`, `to_sec`, `limit`   | Stop departures with live delays & assigned vehicles (past dates read from `gtfs_history`) |
| `GET /api/v1/feeds/{slug}/trips/{service_date}/{trip_id}`   | `include_positions` _(default `false`)_ | Full trip execution, stop-by-stop punctuality, and optional GPS track                      |
| `GET /api/v1/feeds/{slug}/blocks/{service_date}/{block_id}` | —                                       | All trips in a daily vehicle duty block                                                    |
| `GET /api/v1/feeds/{slug}/routes/{route_id}/punctuality`    | `from`, `to` _(YYYY-MM-DD)_             | Aggregated early / on-time / late counts, cancellations, avg, p50, and p95 delay           |

### Vehicles

| Method & Path                                              | Query Params                      | Description                                                                |
| :--------------------------------------------------------- | :-------------------------------- | :------------------------------------------------------------------------- |
| `GET /api/v1/feeds/{slug}/vehicles`                        | `q`, `limit`                      | Search recently seen vehicles by `vehicle_id`, `label`, or `license_plate` |
| `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/trips`     | `from`, `to` _(YYYY-MM-DD)_       | Chronological trips & blocks operated by this vehicle                      |
| `GET /api/v1/feeds/{slug}/vehicles/{vehicle_id}/positions` | `from`, `to` _(RFC3339)_, `limit` | Timestamped GPS breadcrumbs (speed, bearing, occupancy, stop progress)     |

> **Note on `composite` feeds:** For feeds configured with `trip_key_mode = 'composite'`, `trip_id` uses the canonical format `{route_id}:{direction_id}:{start_time_sec}` (e.g., `10550:0:29700`).

## Quick Examples

```bash
# Live vehicles across all feeds inside a bounding box (min_lat,min_lon,max_lat,max_lon)
curl "http://localhost:3000/api/v1/vehicles/live?bbox=61.40,23.15,61.70,24.75"

# Live departures at a stop
curl "http://localhost:3000/api/v1/feeds/tampere/stops/0533/departures"

# Search a vehicle by fleet number / plate and inspect its history
curl "http://localhost:3000/api/v1/feeds/tampere/vehicles?q=56920_1"
curl "http://localhost:3000/api/v1/feeds/tampere/vehicles/56920_1/trips"
curl "http://localhost:3000/api/v1/feeds/tampere/vehicles/56920_1/positions"

# Inspect a trip's stop-by-stop punctuality and GPS track
curl "http://localhost:3000/api/v1/feeds/tampere/trips/2025-05-12/10550:0:29700?include_positions=true"
```
