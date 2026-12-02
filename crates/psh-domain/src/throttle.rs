//! Brakes on password guessing.
//!
//! Failed proofs are counted per target (an account or a public link), per
//! client address, and per target from one address. Once a counter reaches
//! its limit, further attempts on it are refused until its window ends,
//! with the time left as the retry delay. Opening handshakes is counted per
//! address too, since each one is a database write.
//!
//! Counters are fixed windows kept in memory, so they reset when the server
//! restarts and are not shared between server processes. A refused attempt
//! does not extend a window, so a client that waits as told always gets
//! another try.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::time::{Clock, UnixTime};
use crate::{Error, Result};

/// At most `attempts` within `window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub attempts: u32,
    pub window: Duration,
}

impl Limit {
    pub const fn new(attempts: u32, window: Duration) -> Self {
        Self { attempts, window }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThrottleConfig {
    pub enabled: bool,
    /// Failed proofs for one account or public link, from anywhere. The
    /// brake on guessing spread over many addresses.
    pub per_target: Limit,
    /// Failed proofs from one address, whatever the target.
    pub per_address: Limit,
    /// Failed proofs for one target from one address. Cleared by a success.
    pub per_target_address: Limit,
    /// Handshakes one address opens.
    pub handshakes_per_address: Limit,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        const QUARTER_HOUR: Duration = Duration::from_secs(15 * 60);
        Self {
            enabled: true,
            per_target: Limit::new(30, QUARTER_HOUR),
            per_address: Limit::new(30, QUARTER_HOUR),
            per_target_address: Limit::new(10, QUARTER_HOUR),
            handshakes_per_address: Limit::new(120, Duration::from_secs(60)),
        }
    }
}

impl ThrottleConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

/// Above this many counters, expired ones are dropped; if that is not
/// enough, new counters are not created (attempts are let through) rather
/// than letting memory grow without bound.
const MAX_COUNTERS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Target(String),
    Address(IpAddr),
    TargetAddress(String, IpAddr),
    Handshakes(IpAddr),
}

#[derive(Debug, Clone, Copy)]
struct Counter {
    count: u32,
    resets_at: UnixTime,
}

#[derive(Debug, Clone)]
pub struct Throttle {
    config: ThrottleConfig,
    clock: Arc<dyn Clock>,
    counters: Arc<Mutex<HashMap<Key, Counter>>>,
}

impl Throttle {
    pub fn new(config: ThrottleConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            clock,
            counters: Arc::default(),
        }
    }

    /// Count a handshake from `address`; refuse it if there were too many.
    pub fn handshake(&self, address: Option<IpAddr>) -> Result<()> {
        let Some(address) = address.filter(|_| self.config.enabled) else {
            return Ok(());
        };
        let key = Key::Handshakes(address);
        let limit = self.config.handshakes_per_address;
        let now = self.clock.now();
        let mut counters = self.lock();
        refused(&counters, &key, limit, now)?;
        count(&mut counters, key, limit, now);
        Ok(())
    }

    /// Whether a proof for `target` from `address` may be checked now.
    pub fn check(&self, target: &str, address: Option<IpAddr>) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }
        let now = self.clock.now();
        let counters = self.lock();
        for (key, limit) in self.keys(target, address) {
            refused(&counters, &key, limit, now)?;
        }
        Ok(())
    }

    /// Record a failed proof.
    pub fn failed(&self, target: &str, address: Option<IpAddr>) {
        if !self.config.enabled {
            return;
        }
        let now = self.clock.now();
        let mut counters = self.lock();
        for (key, limit) in self.keys(target, address) {
            count(&mut counters, key, limit, now);
        }
    }

    /// Record a successful proof: the target's own address starts over.
    pub fn succeeded(&self, target: &str, address: Option<IpAddr>) {
        if let Some(address) = address {
            self.lock()
                .remove(&Key::TargetAddress(target.to_owned(), address));
        }
    }

    fn keys(&self, target: &str, address: Option<IpAddr>) -> Vec<(Key, Limit)> {
        let mut keys = vec![(Key::Target(target.to_owned()), self.config.per_target)];
        if let Some(address) = address {
            keys.push((Key::Address(address), self.config.per_address));
            keys.push((
                Key::TargetAddress(target.to_owned(), address),
                self.config.per_target_address,
            ));
        }
        keys
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Counter>> {
        self.counters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn refused(counters: &HashMap<Key, Counter>, key: &Key, limit: Limit, now: UnixTime) -> Result<()> {
    match counters.get(key) {
        Some(counter) if counter.resets_at > now && counter.count >= limit.attempts => {
            let seconds = u64::try_from(counter.resets_at.0 - now.0).unwrap_or(1);
            Err(Error::TooManyAttempts {
                retry_after: Duration::from_secs(seconds.max(1)),
            })
        }
        _ => Ok(()),
    }
}

fn count(counters: &mut HashMap<Key, Counter>, key: Key, limit: Limit, now: UnixTime) {
    if let Some(counter) = counters.get_mut(&key) {
        if counter.resets_at > now {
            counter.count = counter.count.saturating_add(1);
        } else {
            *counter = Counter {
                count: 1,
                resets_at: now.plus(limit.window),
            };
        }
        return;
    }
    if counters.len() >= MAX_COUNTERS {
        counters.retain(|_, counter| counter.resets_at > now);
        if counters.len() >= MAX_COUNTERS {
            return;
        }
    }
    counters.insert(
        key,
        Counter {
            count: 1,
            resets_at: now.plus(limit.window),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::ManualClock;

    fn throttle(clock: &ManualClock) -> Throttle {
        let minute = Duration::from_secs(60);
        Throttle::new(
            ThrottleConfig {
                enabled: true,
                per_target: Limit::new(5, minute),
                per_address: Limit::new(4, minute),
                per_target_address: Limit::new(3, minute),
                handshakes_per_address: Limit::new(2, minute),
            },
            Arc::new(clock.clone()),
        )
    }

    fn address(last: u8) -> Option<IpAddr> {
        Some(IpAddr::from([192, 0, 2, last]))
    }

    fn retry_after(result: Result<()>) -> Duration {
        match result {
            Err(Error::TooManyAttempts { retry_after }) => retry_after,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn failures_from_one_address_lock_that_target_until_the_window_ends() {
        let clock = ManualClock::at(UnixTime(1_000));
        let throttle = throttle(&clock);
        for _ in 0..3 {
            throttle.check("alice", address(1)).unwrap();
            throttle.failed("alice", address(1));
        }
        clock.advance(Duration::from_secs(20));
        assert_eq!(
            retry_after(throttle.check("alice", address(1))),
            Duration::from_secs(40)
        );
        throttle.check("alice", address(2)).unwrap();
        throttle.check("bob", address(1)).unwrap();
        clock.advance(Duration::from_secs(40));
        throttle.check("alice", address(1)).unwrap();
    }

    #[test]
    fn a_success_clears_its_own_address_only() {
        let clock = ManualClock::at(UnixTime(1_000));
        let throttle = throttle(&clock);
        for _ in 0..3 {
            throttle.failed("alice", address(1));
        }
        throttle.succeeded("alice", address(1));
        throttle.check("alice", address(1)).unwrap();
        throttle.failed("alice", address(1));
        throttle.failed("alice", address(2));
        // Five failures on alice in all.
        retry_after(throttle.check("alice", address(3)));
    }

    #[test]
    fn one_address_guessing_many_targets_is_refused() {
        let clock = ManualClock::at(UnixTime(1_000));
        let throttle = throttle(&clock);
        for target in ["a", "b", "c", "d"] {
            throttle.failed(target, address(1));
        }
        retry_after(throttle.check("e", address(1)));
        throttle.check("e", address(2)).unwrap();
    }

    #[test]
    fn handshakes_are_counted_per_address_and_unknown_addresses_pass() {
        let clock = ManualClock::at(UnixTime(1_000));
        let throttle = throttle(&clock);
        throttle.handshake(address(1)).unwrap();
        throttle.handshake(address(1)).unwrap();
        retry_after(throttle.handshake(address(1)));
        throttle.handshake(address(2)).unwrap();
        for _ in 0..10 {
            throttle.handshake(None).unwrap();
        }
    }

    #[test]
    fn a_disabled_throttle_lets_everything_through() {
        let clock = ManualClock::at(UnixTime(1_000));
        let throttle = Throttle::new(ThrottleConfig::disabled(), Arc::new(clock));
        for _ in 0..100 {
            throttle.failed("alice", address(1));
            throttle.handshake(address(1)).unwrap();
        }
        throttle.check("alice", address(1)).unwrap();
    }
}
