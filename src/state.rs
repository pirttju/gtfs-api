use crate::error::ApiError;
use chrono_tz::Tz;
use deadpool_postgres::Pool;
use moka::future::Cache;
use redis::aio::ConnectionManager;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct FeedMeta {
    pub feed_id: i16,
    #[allow(dead_code)]
    pub slug: String,
    pub timezone: Tz,
    pub is_composite_trip_key: bool,
}

#[derive(Clone)]
pub struct AppState {
    pub pg: Pool,
    pub tile38: Option<ConnectionManager>,
    feed_cache: Cache<String, Option<FeedMeta>>,
}

impl AppState {
    pub fn new(pg: Pool, tile38: Option<ConnectionManager>) -> Self {
        let feed_cache = Cache::builder()
            .max_capacity(500)
            .time_to_live(Duration::from_secs(60))
            .build();
        Self {
            pg,
            tile38,
            feed_cache,
        }
    }

    pub async fn resolve_feed(&self, slug: &str) -> Result<FeedMeta, ApiError> {
        if let Some(cached) = self.feed_cache.get(slug).await {
            return cached.ok_or_else(|| ApiError::NotFound(format!("Feed '{slug}' not found")));
        }

        let client = self.pg.get().await?;
        let row = client
            .query_opt(
                "SELECT feed_id, slug, timezone, trip_key_mode
                 FROM meta.feeds
                 WHERE slug = $1",
                &[&slug],
            )
            .await?;

        let meta = match row {
            Some(r) => {
                let tz_str: String = r.get(2);
                let timezone: Tz = tz_str
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid timezone '{tz_str}' for '{slug}'"))?;
                let mode: String = r.get(3);
                Some(FeedMeta {
                    feed_id: r.get(0),
                    slug: r.get(1),
                    timezone,
                    is_composite_trip_key: mode == "composite",
                })
            }
            None => None,
        };

        self.feed_cache.insert(slug.to_string(), meta.clone()).await;
        meta.ok_or_else(|| ApiError::NotFound(format!("Feed '{slug}' not found")))
    }
}