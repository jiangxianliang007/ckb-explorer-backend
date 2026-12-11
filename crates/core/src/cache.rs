use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Mutex;

/// Cache abstraction. Legacy uses Redis; tests/local dev fall back to memory.
#[async_trait]
pub trait CacheStore: Send + Sync {
    async fn get(&self, key: &str) -> Option<String>;
    async fn set(&self, key: &str, value: &str, ttl_secs: u64);
}

#[derive(Default)]
pub struct MemoryCache {
    inner: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl CacheStore for MemoryCache {
    async fn get(&self, key: &str) -> Option<String> {
        self.inner.lock().unwrap().get(key).cloned()
    }
    async fn set(&self, key: &str, value: &str, _ttl_secs: u64) {
        self.inner
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
    }
}

/// Redis-backed store if `redis_url` is set and reachable; otherwise memory.
pub struct Cache {
    inner: CacheKind,
}
enum CacheKind {
    Memory(MemoryCache),
    Redis(redis::aio::ConnectionManager),
}

impl Cache {
    pub async fn new(redis_url: &Option<String>) -> Self {
        if let Some(url) = redis_url {
            if let Ok(client) = redis::Client::open(url.clone()) {
                if let Ok(mgr) = client.get_connection_manager().await {
                    return Self {
                        inner: CacheKind::Redis(mgr),
                    };
                }
            }
        }
        Self {
            inner: CacheKind::Memory(MemoryCache::default()),
        }
    }
    pub fn memory() -> Self {
        Self {
            inner: CacheKind::Memory(MemoryCache::default()),
        }
    }
}

#[async_trait]
impl CacheStore for Cache {
    async fn get(&self, key: &str) -> Option<String> {
        use redis::AsyncCommands;
        match &self.inner {
            CacheKind::Memory(m) => m.get(key).await,
            CacheKind::Redis(mgr) => mgr.clone().get(key).await.ok(),
        }
    }
    async fn set(&self, key: &str, value: &str, ttl_secs: u64) {
        use redis::AsyncCommands;
        match &self.inner {
            CacheKind::Memory(m) => m.set(key, value, ttl_secs).await,
            CacheKind::Redis(mgr) => {
                let _: Result<(), _> = mgr.clone().set_ex(key, value, ttl_secs).await;
            }
        }
    }
}
