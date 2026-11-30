//! Fault injection, for testing how apps cope with a slow or failing server.
//!
//! Off unless configured. When on, a middleware between the request log and
//! the handlers can, per request:
//!
//! - add latency (a base delay plus uniform jitter);
//! - answer `503` or `429` with `Retry-After`, which the SDK retries;
//! - answer `401` to a request with an access token, which makes the SDK
//!   refresh its tokens and retry once;
//! - run the handler, then hold the response, so a client with a short
//!   timeout gives up on a change that was applied;
//! - run the handler, then drop the response body, so the change is applied
//!   but the client sees a broken connection.
//!
//! Each fault fires either at random with a given rate or deterministically
//! on the first eligible request and every Nth after it, which is what tests
//! use. The request log
//! names the injected fault and `/metrics` counts it, so a failure seen in an
//! app can be matched to the fault that caused it. The faults mirror the
//! proton-drive-linux simulation's catalogue, but over real HTTP.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use psh_wire::{Code, ErrorBody};

/// When a fault fires.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Trigger {
    #[default]
    Never,
    /// At random, for this fraction of eligible requests (`0.0..=1.0`).
    Rate(f64),
    /// On the first eligible request and every Nth after it: the 1st, the
    /// (N+1)th, the (2N+1)th, and so on. A large N fires once.
    Every(u64),
}

/// Latency added before a request is handled: `base` plus a uniformly
/// random part of `jitter`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latency {
    pub base: Duration,
    pub jitter: Duration,
}

impl Latency {
    /// Same machine or wired LAN.
    pub const LAN: Self = Self::new(1, 2);
    /// A home Wi-Fi link to a nearby server.
    pub const WIFI: Self = Self::new(20, 30);
    /// A mobile connection.
    pub const MOBILE: Self = Self::new(120, 160);

    const fn new(base_ms: u64, jitter_ms: u64) -> Self {
        Self {
            base: Duration::from_millis(base_ms),
            jitter: Duration::from_millis(jitter_ms),
        }
    }

    fn is_zero(&self) -> bool {
        self.base.is_zero() && self.jitter.is_zero()
    }
}

/// What to inject. The default injects nothing.
#[derive(Debug, Clone, Default)]
pub struct FaultProfile {
    pub latency: Latency,
    /// Answer `503 Service Unavailable` with `Retry-After`.
    pub unavailable: Trigger,
    /// Answer `429 Too Many Requests` with `Retry-After`.
    pub throttle: Trigger,
    /// The `Retry-After` sent with `503` and `429`, in whole seconds.
    pub retry_after: Duration,
    /// Answer `401` to requests that carry an access token, as if it had
    /// expired. `auth/v4/refresh` itself is never refused.
    pub expire_token: Trigger,
    /// Handle the request, then wait `stall_for` before answering.
    pub stall: Trigger,
    pub stall_for: Duration,
    /// Handle the request, then fail the response body.
    pub drop_response: Trigger,
    /// Also inject on block storage routes, not only the API.
    pub storage: bool,
    /// Seed for the random triggers and jitter, for reproducible runs.
    /// Unset, each run differs.
    pub seed: Option<u64>,
}

impl FaultProfile {
    /// Whether any fault is configured.
    pub fn is_active(&self) -> bool {
        !self.latency.is_zero()
            || [
                self.unavailable,
                self.throttle,
                self.expire_token,
                self.stall,
                self.drop_response,
            ]
            .iter()
            .any(|t| *t != Trigger::Never)
    }
}

/// The kinds of fault, as named in logs and metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FaultKind {
    Unavailable,
    Throttle,
    ExpireToken,
    Stall,
    DropResponse,
}

impl FaultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FaultKind::Unavailable => "unavailable",
            FaultKind::Throttle => "throttle",
            FaultKind::ExpireToken => "expire_token",
            FaultKind::Stall => "stall",
            FaultKind::DropResponse => "drop_response",
        }
    }
}

/// Marks a response a fault produced, for the request log and metrics.
#[derive(Debug, Clone, Copy)]
pub struct Injected(pub FaultKind);

/// The current profile and its counters, cheap to clone. The profile can be
/// replaced while the server runs.
#[derive(Debug, Clone, Default)]
pub struct Faults(Arc<RwLock<Arc<Inner>>>);

#[derive(Debug, Default)]
struct Inner {
    profile: FaultProfile,
    /// Eligible requests seen per fault, for `Trigger::Every`.
    seen: [AtomicU64; 5],
    /// Draws taken from the random sequence.
    draws: AtomicU64,
}

impl Faults {
    pub fn new(profile: FaultProfile) -> Self {
        Self(Arc::new(RwLock::new(Arc::new(Inner::new(profile)))))
    }

    /// Replace the profile. `Every` counters and the seeded sequence start
    /// over.
    pub fn set(&self, profile: FaultProfile) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Inner::new(profile));
    }

    /// The profile in force.
    pub fn profile(&self) -> FaultProfile {
        self.current().profile.clone()
    }

    pub fn is_active(&self) -> bool {
        self.current().profile.is_active()
    }

    fn current(&self) -> Arc<Inner> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Inner {
    fn new(profile: FaultProfile) -> Self {
        Self {
            profile,
            ..Self::default()
        }
    }

    fn fires(&self, kind: FaultKind) -> bool {
        let trigger = match kind {
            FaultKind::Unavailable => self.profile.unavailable,
            FaultKind::Throttle => self.profile.throttle,
            FaultKind::ExpireToken => self.profile.expire_token,
            FaultKind::Stall => self.profile.stall,
            FaultKind::DropResponse => self.profile.drop_response,
        };
        match trigger {
            Trigger::Never => false,
            Trigger::Rate(rate) => self.uniform() < rate,
            Trigger::Every(0) => false,
            Trigger::Every(n) => {
                let seen = self.seen[kind as usize].fetch_add(1, Ordering::Relaxed);
                seen.is_multiple_of(n)
            }
        }
    }

    fn latency(&self) -> Duration {
        let Latency { base, jitter } = self.profile.latency;
        base + jitter.mul_f64(self.uniform())
    }

    /// A uniform draw in `[0, 1)`: seeded splitmix64, or the OS generator.
    fn uniform(&self) -> f64 {
        let bits = match self.profile.seed {
            Some(seed) => {
                let n = self.draws.fetch_add(1, Ordering::Relaxed);
                splitmix64(seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
            }
            None => {
                let bytes = psh_domain::ids::random_bytes(8);
                u64::from_le_bytes(bytes.try_into().unwrap_or_default())
            }
        };
        (bits >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const REFRESH_PATH: &str = "/auth/v4/refresh";

/// Middleware state: the faults, and whether the routes are block storage.
#[derive(Debug, Clone)]
pub struct FaultLayer {
    pub faults: Faults,
    pub storage: bool,
}

pub async fn inject(State(layer): State<FaultLayer>, request: Request, next: Next) -> Response {
    let faults = layer.faults.current();
    if !faults.profile.is_active() || (layer.storage && !faults.profile.storage) {
        return next.run(request).await;
    }
    let delay = faults.latency();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let profile = &faults.profile;
    if faults.fires(FaultKind::Unavailable) {
        return retry_later(
            FaultKind::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            Code::SERVICE_UNAVAILABLE,
            profile.retry_after,
        );
    }
    if faults.fires(FaultKind::Throttle) {
        return retry_later(
            FaultKind::Throttle,
            StatusCode::TOO_MANY_REQUESTS,
            Code::TOO_MANY_REQUESTS,
            profile.retry_after,
        );
    }
    let has_token = request.headers().contains_key(AUTHORIZATION);
    if has_token && request.uri().path() != REFRESH_PATH && faults.fires(FaultKind::ExpireToken) {
        return refusal(
            FaultKind::ExpireToken,
            StatusCode::UNAUTHORIZED,
            Code::UNAUTHORIZED,
            "Invalid access token",
        );
    }
    let mut response = next.run(request).await;
    if faults.fires(FaultKind::Stall) {
        tokio::time::sleep(profile.stall_for).await;
        response.extensions_mut().insert(Injected(FaultKind::Stall));
    }
    if faults.fires(FaultKind::DropResponse) {
        let (mut parts, _) = response.into_parts();
        parts.extensions.insert(Injected(FaultKind::DropResponse));
        let broken = futures_util::stream::iter([Err::<Bytes, _>(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "fault injection dropped the response",
        ))]);
        return Response::from_parts(parts, Body::from_stream(broken));
    }
    response
}

fn retry_later(kind: FaultKind, status: StatusCode, code: Code, after: Duration) -> Response {
    let message = match kind {
        FaultKind::Throttle => "Too many requests, retry later",
        _ => "Service unavailable, retry later",
    };
    let mut response = refusal(kind, status, code, message);
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(after.as_secs()));
    response
}

fn refusal(kind: FaultKind, status: StatusCode, code: Code, message: &str) -> Response {
    let body = ErrorBody {
        code,
        error: message.into(),
        details: None,
    };
    let mut response = (status, Json(body)).into_response();
    response.extensions_mut().insert(code);
    response.extensions_mut().insert(Injected(kind));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(profile: FaultProfile) -> Arc<Inner> {
        Faults::new(profile).current()
    }

    #[test]
    fn every_fires_on_each_nth_request() {
        let faults = with(FaultProfile {
            throttle: Trigger::Every(3),
            ..FaultProfile::default()
        });
        let fired: Vec<bool> = (0..6).map(|_| faults.fires(FaultKind::Throttle)).collect();
        assert_eq!(fired, [true, false, false, true, false, false]);
        assert!(!faults.fires(FaultKind::Unavailable));
    }

    #[test]
    fn a_seeded_rate_is_reproducible_and_roughly_right() {
        let profile = FaultProfile {
            unavailable: Trigger::Rate(0.25),
            seed: Some(7),
            ..FaultProfile::default()
        };
        let run = |faults: Arc<Inner>| -> Vec<bool> {
            (0..2000)
                .map(|_| faults.fires(FaultKind::Unavailable))
                .collect()
        };
        let first = run(with(profile.clone()));
        assert_eq!(first, run(with(profile)));
        let hits = first.iter().filter(|f| **f).count();
        assert!((400..600).contains(&hits), "{hits} of 2000");
    }

    #[test]
    fn latency_stays_within_base_and_jitter() {
        let faults = with(FaultProfile {
            latency: Latency::WIFI,
            seed: Some(1),
            ..FaultProfile::default()
        });
        for _ in 0..100 {
            let delay = faults.latency();
            assert!(delay >= Latency::WIFI.base);
            assert!(delay < Latency::WIFI.base + Latency::WIFI.jitter);
        }
    }

    #[test]
    fn a_new_profile_replaces_the_old_one_and_its_counters() {
        let faults = Faults::new(FaultProfile {
            throttle: Trigger::Every(2),
            ..FaultProfile::default()
        });
        assert!(faults.current().fires(FaultKind::Throttle));
        faults.set(FaultProfile {
            throttle: Trigger::Every(2),
            ..FaultProfile::default()
        });
        assert!(faults.current().fires(FaultKind::Throttle));
        assert!(!faults.current().fires(FaultKind::Throttle));
        faults.set(FaultProfile::default());
        assert!(!faults.is_active());
    }

    #[test]
    fn only_a_configured_profile_is_active() {
        assert!(!FaultProfile::default().is_active());
        assert!(
            FaultProfile {
                latency: Latency::LAN,
                ..FaultProfile::default()
            }
            .is_active()
        );
        assert!(
            FaultProfile {
                drop_response: Trigger::Rate(0.1),
                ..FaultProfile::default()
            }
            .is_active()
        );
    }
}
