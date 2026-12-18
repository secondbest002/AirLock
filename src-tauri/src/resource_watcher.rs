use crate::security;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct ResourceUpdateEvent {
    pub uri: String,
}

struct WatcherInner {
    watcher: Option<RecommendedWatcher>,
    watched_dirs: HashSet<PathBuf>,
    path_to_uris: Arc<Mutex<HashMap<PathBuf, HashSet<String>>>>,
}

pub struct ResourceSubscriptionManager {
    subscriptions: RwLock<HashMap<String, HashSet<String>>>,
    broadcast_tx: broadcast::Sender<ResourceUpdateEvent>,
    watcher_state: Mutex<WatcherInner>,
}

impl Default for ResourceSubscriptionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceSubscriptionManager {
    pub fn new() -> Self {
        let (broadcast_tx, _) = broadcast::channel(256);
        Self {
            subscriptions: RwLock::new(HashMap::new()),
            broadcast_tx,
            watcher_state: Mutex::new(WatcherInner {
                watcher: None,
                watched_dirs: HashSet::new(),
                path_to_uris: Arc::new(Mutex::new(HashMap::new())),
            }),
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<ResourceUpdateEvent> {
        self.broadcast_tx.subscribe()
    }

    pub fn notify_uri_changed(&self, uri: &str) {
        let clean = uri.trim();
        if !clean.is_empty() {
            let _ = self.broadcast_tx.send(ResourceUpdateEvent {
                uri: clean.to_string(),
            });
        }
    }

    fn is_handoff_allowed(path: &std::path::Path) -> bool {
        let norm = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        norm.ends_with("/.airlock/handoff.md") || norm.ends_with(".airlock/handoff.md")
    }

    pub async fn subscribe(
        &self,
        session_id: &str,
        uri: &str,
        resolved_path: Option<PathBuf>,
        sensitive_patterns: &[String],
    ) -> Result<(), String> {
        let sid = session_id.trim();
        let clean_uri = uri.trim();
        if sid.is_empty() || clean_uri.is_empty() {
            return Err("session_id dan uri wajib diisi untuk resources/subscribe.".to_string());
        }

        if let Some(ref target_path) = resolved_path {
            if !Self::is_handoff_allowed(target_path) {
                if let Some(pat) = security::is_sensitive_path(target_path, sensitive_patterns) {
                    return Err(format!(
                        "Langganan ditolak: path cocok dengan pola sensitif '{pat}'."
                    ));
                }
            }
            self.register_file_watch(target_path.clone(), clean_uri.to_string())?;
        }

        let mut subs = self.subscriptions.write().await;
        subs.entry(sid.to_string())
            .or_default()
            .insert(clean_uri.to_string());
        Ok(())
    }

    pub async fn unsubscribe(&self, session_id: &str, uri: &str) {
        let sid = session_id.trim();
        let clean_uri = uri.trim();
        let mut subs = self.subscriptions.write().await;
        if let Some(set) = subs.get_mut(sid) {
            set.remove(clean_uri);
            if set.is_empty() {
                subs.remove(sid);
            }
        }
    }

    pub async fn clear_session(&self, session_id: &str) {
        let sid = session_id.trim();
        self.subscriptions.write().await.remove(sid);
        self.gc_unreferenced_watches().await;
    }

    pub async fn gc_unreferenced_watches(&self) {
        let active_uris: HashSet<String> = {
            let subs = self.subscriptions.read().await;
            subs.values().flat_map(|s| s.iter().cloned()).collect()
        };
        let mut inner = self.watcher_state.lock().unwrap_or_else(|e| e.into_inner());
        let active_dirs: HashSet<PathBuf> = {
            let mut map = inner
                .path_to_uris
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, uris| {
                uris.retain(|u| active_uris.contains(u));
                !uris.is_empty()
            });
            map.keys()
                .map(|p| {
                    if p.is_dir() {
                        p.clone()
                    } else {
                        p.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| p.clone())
                    }
                })
                .collect()
        };
        let stale_dirs: Vec<PathBuf> = inner
            .watched_dirs
            .iter()
            .filter(|d| !active_dirs.contains(*d))
            .cloned()
            .collect();
        for dir in stale_dirs {
            if let Some(ref mut watcher) = inner.watcher {
                let _ = watcher.unwatch(&dir);
            }
            inner.watched_dirs.remove(&dir);
        }
    }

    pub async fn is_session_subscribed(&self, session_id: &str, uri: &str) -> bool {
        let subs = self.subscriptions.read().await;
        subs.get(session_id.trim())
            .map(|set| set.contains(uri.trim()))
            .unwrap_or(false)
    }

    fn register_file_watch(&self, target_path: PathBuf, uri: String) -> Result<(), String> {
        let watch_dir = if target_path.is_dir() {
            target_path.clone()
        } else {
            target_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| target_path.clone())
        };
        if !watch_dir.exists() {
            return Ok(());
        }

        let mut inner = self.watcher_state.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut map = inner
                .path_to_uris
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.entry(target_path).or_default().insert(uri);
        }

        if inner.watcher.is_none() {
            let tx = self.broadcast_tx.clone();
            let path_map = Arc::clone(&inner.path_to_uris);
            let last_emitted: Arc<Mutex<HashMap<String, Instant>>> =
                Arc::new(Mutex::new(HashMap::new()));

            let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
                let Ok(event) = res else {
                    return;
                };
                if event.paths.is_empty() {
                    return;
                }
                let now = Instant::now();
                let map = path_map.lock().unwrap_or_else(|e| e.into_inner());
                let mut debounce = last_emitted.lock().unwrap_or_else(|e| e.into_inner());
                for changed in &event.paths {
                    if let Some(uris) = map.get(changed) {
                        for u in uris {
                            let should_emit = debounce
                                .get(u)
                                .map(|prev| now.duration_since(*prev) >= Duration::from_millis(300))
                                .unwrap_or(true);
                            if should_emit {
                                debounce.insert(u.clone(), now);
                                let _ = tx.send(ResourceUpdateEvent { uri: u.clone() });
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("Gagal menginisialisasi file watcher: {e}"))?;
            inner.watcher = Some(watcher);
        }

        if !inner.watched_dirs.contains(&watch_dir) {
            if let Some(ref mut w) = inner.watcher {
                w.watch(&watch_dir, RecursiveMode::NonRecursive)
                    .map_err(|e| format!("Gagal memantau folder '{}': {e}", watch_dir.display()))?;
                inner.watched_dirs.insert(watch_dir);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_resource_subscription_lifecycle_and_event_delivery() {
        let mgr = ResourceSubscriptionManager::new();
        let mut rx = mgr.subscribe_events();

        mgr.subscribe("sess-1", "airlock://handoff", None, &[])
            .await
            .unwrap();
        assert!(mgr.is_session_subscribed("sess-1", "airlock://handoff").await);
        assert!(!mgr.is_session_subscribed("sess-2", "airlock://handoff").await);

        mgr.notify_uri_changed("airlock://handoff");
        let evt = rx.recv().await.unwrap();
        assert_eq!(evt.uri, "airlock://handoff");

        mgr.unsubscribe("sess-1", "airlock://handoff").await;
        assert!(!mgr.is_session_subscribed("sess-1", "airlock://handoff").await);
    }

    #[tokio::test]
    async fn test_resource_watcher_blocks_sensitive_env_paths() {
        let mgr = ResourceSubscriptionManager::new();
        let patterns = vec![".env".to_string(), "*.key".to_string()];
        let err = mgr
            .subscribe(
                "sess-1",
                "file:///workspace/.env",
                Some(PathBuf::from("/workspace/.env")),
                &patterns,
            )
            .await;
        assert!(err.is_err(), "sensitive .env subscription must be rejected");

        // .airlock/HANDOFF.md must be allowed
        let ok = mgr
            .subscribe(
                "sess-1",
                "airlock://handoff",
                Some(PathBuf::from("/workspace/.airlock/HANDOFF.md")),
                &patterns,
            )
            .await;
        assert!(ok.is_ok(), ".airlock/HANDOFF.md must be allowed");
    }
}
