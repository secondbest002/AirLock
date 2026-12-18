use crate::state::AppState;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_TRACKED_KEYS: usize = 2048;

#[derive(Clone)]
pub struct RateLimitLayerState {
    pub limiter: Arc<SlidingWindowLimiter>,
    pub app_state: Arc<AppState>,
}

pub struct SlidingWindowLimiter {
    max_requests: usize,
    window: Duration,
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl SlidingWindowLimiter {
    pub fn new(max_requests: usize, window: Duration) -> Self {
        Self {
            max_requests: max_requests.max(1),
            window,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn check_and_record(&self, key: &str, now: Instant) -> Result<(), u64> {
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());

        if guard.len() >= MAX_TRACKED_KEYS && !guard.contains_key(key) {
            let window = self.window;
            guard.retain(|_, q| {
                while let Some(&front) = q.front() {
                    if now.saturating_duration_since(front) >= window {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });

            // Hard cap: if all tracked keys are still active after retain, evict the least-recently-active key
            if guard.len() >= MAX_TRACKED_KEYS && !guard.contains_key(key) {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, q)| q.back().copied().unwrap_or(now))
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                } else {
                    return Err(self.window.as_secs().max(1));
                }
            }
        }

        let queue = guard.entry(key.to_string()).or_default();
        while let Some(&front) = queue.front() {
            if now.saturating_duration_since(front) >= self.window {
                queue.pop_front();
            } else {
                break;
            }
        }

        if queue.len() >= self.max_requests {
            let retry_after = queue
                .front()
                .map(|&oldest| {
                    self.window
                        .saturating_sub(now.saturating_duration_since(oldest))
                        .as_secs()
                        .max(1)
                })
                .unwrap_or(1);
            return Err(retry_after);
        }

        queue.push_back(now);
        Ok(())
    }

    #[cfg(test)]
    pub fn tracked_key_count(&self) -> usize {
        let guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }
}

pub fn extract_client_key(
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
    trust_proxy_headers: bool,
) -> String {
    let peer_is_loopback = peer_addr
        .map(|addr| addr.ip().is_loopback())
        .unwrap_or(false);

    if trust_proxy_headers && peer_is_loopback {
        if let Some(forwarded) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| s.parse::<std::net::IpAddr>().is_ok())
            .or_else(|| {
                headers
                    .get("x-forwarded-for")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.split(',').next())
                    .map(str::trim)
                    .filter(|s| s.parse::<std::net::IpAddr>().is_ok())
            })
            .or_else(|| {
                headers
                    .get("x-real-ip")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| s.parse::<std::net::IpAddr>().is_ok())
            })
        {
            return forwarded.chars().take(64).collect();
        }
    }

    peer_addr
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "local".to_string())
        .chars()
        .take(64)
        .collect()
}

pub async fn rate_limit_middleware(
    State(layer_state): State<RateLimitLayerState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let peer_addr = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    let trust_proxy_headers = layer_state.app_state.tunnel_running.load(Ordering::SeqCst);
    let key = extract_client_key(req.headers(), peer_addr, trust_proxy_headers);
    match layer_state.limiter.check_and_record(&key, Instant::now()) {
        Ok(()) => next.run(req).await,
        Err(retry_after) => {
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": "rate_limit_exceeded",
                    "error_description": "Too many requests. Please retry later.",
                    "retry_after_secs": retry_after
                })),
            )
                .into_response();
            if let Ok(val) = HeaderValue::from_str(&retry_after.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
            resp
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn test_extract_client_key_ignores_spoofed_proxy_headers_when_tunnel_inactive() {
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.99"));
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.7"));
        let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 54321);

        assert_eq!(extract_client_key(&headers, Some(loopback), false), "127.0.0.1");
        assert_eq!(extract_client_key(&headers, None, false), "local");
    }

    #[test]
    fn test_extract_client_key_honors_proxy_headers_only_from_loopback_when_tunnel_active() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.42, 10.0.0.1"));
        let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 54321);
        let remote = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 5)), 54321);

        assert_eq!(extract_client_key(&headers, Some(loopback), true), "203.0.113.42");
        assert_eq!(extract_client_key(&headers, Some(remote), true), "198.51.100.5");
    }

    #[test]
    fn test_sliding_window_limiter_enforces_hard_max_tracked_keys_cap() {
        let limiter = SlidingWindowLimiter::new(5, Duration::from_secs(60));
        let base = Instant::now();

        for i in 0..(MAX_TRACKED_KEYS + 300) {
            let key = format!("client-{i}");
            let ts = base + Duration::from_millis(i as u64);
            assert!(limiter.check_and_record(&key, ts).is_ok());
            assert!(
                limiter.tracked_key_count() <= MAX_TRACKED_KEYS,
                "tracked keys exceeded hard cap at iteration {i}"
            );
        }
        assert_eq!(limiter.tracked_key_count(), MAX_TRACKED_KEYS);
    }
}
