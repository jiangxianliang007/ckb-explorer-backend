use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use std::time::Duration;

/// Prefix applied to all Redis keys written by the Rust API to avoid collisions
/// when sharing a Redis instance with legacy Rails / Sidekiq.
pub const KEY_PREFIX: &str = "ckb_explorer_rust:";

/// Cache abstraction backed by Redis in production.
#[async_trait]
pub trait CacheStore: Send + Sync {
    async fn get(&self, key: &str) -> Option<String>;
    async fn set(&self, key: &str, value: &str, ttl_secs: u64);
}

/// Redis-backed cache. Requires `REDIS_URL` and a live Redis connection.
pub struct Cache {
    mgr: redis::aio::ConnectionManager,
}

impl Cache {
    /// Connect to Redis and verify connectivity with PING.
    /// Fails if `redis_url` is unset/empty or if connecting/pinging fails.
    pub async fn connect(redis_url: &Option<String>) -> Result<Self> {
        let url = redis_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| anyhow!("REDIS_URL is required (in-process memory cache is disabled)"))?;
        let client = redis::Client::open(url)
            .with_context(|| "invalid REDIS_URL")?;
        let cfg = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Duration::from_secs(5))
            .set_response_timeout(Duration::from_secs(5))
            .set_number_of_retries(1);
        let mut mgr = tokio::time::timeout(
            Duration::from_secs(5),
            client.get_connection_manager_with_config(cfg),
        )
        .await
        .map_err(|_| anyhow!("timed out connecting to Redis"))?
        .with_context(|| "failed to connect to Redis")?;
        let _: String = tokio::time::timeout(
            Duration::from_secs(5),
            redis::cmd("PING").query_async(&mut mgr),
        )
        .await
        .map_err(|_| anyhow!("timed out waiting for Redis PING"))?
        .with_context(|| "Redis PING check failed")?;
        Ok(Self { mgr })
    }

    fn prefixed(key: &str) -> String {
        format!("{KEY_PREFIX}{key}")
    }
}

#[async_trait]
impl CacheStore for Cache {
    async fn get(&self, key: &str) -> Option<String> {
        use redis::AsyncCommands;
        let full_key = Self::prefixed(key);
        match self.mgr.clone().get::<_, Option<String>>(&full_key).await {
            Ok(val) => val,
            Err(e) => {
                tracing::warn!(key = %full_key, error = %e, "redis get failed");
                None
            }
        }
    }

    async fn set(&self, key: &str, value: &str, ttl_secs: u64) {
        use redis::AsyncCommands;
        if ttl_secs == 0 {
            return;
        }
        let full_key = Self::prefixed(key);
        if let Err(e) = self
            .mgr
            .clone()
            .set_ex::<_, _, ()>(&full_key, value, ttl_secs)
            .await
        {
            tracing::warn!(key = %full_key, ttl_secs, error = %e, "redis set_ex failed");
        }
    }
}

/// No-op cache store for offline unit/integration tests that do not run Redis.
/// Never used in production (`AppState::from_config` always requires Redis).
#[derive(Default)]
pub struct NoopCache;

#[async_trait]
impl CacheStore for NoopCache {
    async fn get(&self, _key: &str) -> Option<String> {
        None
    }

    async fn set(&self, _key: &str, _value: &str, _ttl_secs: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connect_fails_when_redis_url_missing_or_empty() {
        assert!(Cache::connect(&None).await.is_err());
        assert!(Cache::connect(&Some(String::new())).await.is_err());
        assert!(Cache::connect(&Some("   ".to_string())).await.is_err());
    }

    #[tokio::test]
    async fn connect_fails_on_invalid_or_unreachable_redis() {
        assert!(Cache::connect(&Some("not-a-valid-url".to_string()))
            .await
            .is_err());
        assert!(Cache::connect(&Some("redis://127.0.0.1:1".to_string()))
            .await
            .is_err());
    }
}
