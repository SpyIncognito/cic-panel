//! Rate limits: failures in a sliding window (logins, setup codes, sign-ups, connection tokens),
//! and a token bucket for the messages a fleet connection may send.

use std::collections::{HashMap, VecDeque};

/// Keys tracked at once; past this the oldest-touched are dropped, so a flood of addresses
/// cannot grow memory without bound.
const MAX_KEYS: usize = 10_000;

/// Counts failures per key; a key with `max` failures inside `window_ms` is blocked until the
/// oldest of them leaves the window.
#[derive(Debug)]
pub struct Failures {
    max: usize,
    window_ms: i64,
    seen: HashMap<String, VecDeque<i64>>,
}

impl Failures {
    pub fn new(max: usize, window_ms: i64) -> Self {
        Self {
            max,
            window_ms,
            seen: HashMap::new(),
        }
    }

    fn prune(&mut self, key: &str, now_ms: i64) {
        if let Some(times) = self.seen.get_mut(key) {
            while times.front().is_some_and(|t| now_ms - t >= self.window_ms) {
                times.pop_front();
            }
            if times.is_empty() {
                self.seen.remove(key);
            }
        }
    }

    pub fn blocked(&mut self, key: &str, now_ms: i64) -> bool {
        self.prune(key, now_ms);
        self.seen.get(key).is_some_and(|t| t.len() >= self.max)
    }

    pub fn fail(&mut self, key: &str, now_ms: i64) {
        self.prune(key, now_ms);
        if self.seen.len() >= MAX_KEYS && !self.seen.contains_key(key) {
            let window = self.window_ms;
            self.seen
                .retain(|_, t| t.back().is_some_and(|last| now_ms - last < window));
            if self.seen.len() >= MAX_KEYS {
                return;
            }
        }
        let times = self.seen.entry(key.to_owned()).or_default();
        times.push_back(now_ms);
        while times.len() > self.max {
            times.pop_front();
        }
    }

    pub fn clear(&mut self, key: &str) {
        self.seen.remove(key);
    }
}

/// Up to `burst` at once, refilled at `per_sec`.
#[derive(Debug)]
pub struct Bucket {
    burst: f64,
    per_sec: f64,
    tokens: f64,
    last_ms: i64,
}

impl Bucket {
    pub fn new(burst: u32, per_sec: u32, now_ms: i64) -> Self {
        Self {
            burst: f64::from(burst),
            per_sec: f64::from(per_sec),
            tokens: f64::from(burst),
            last_ms: now_ms,
        }
    }

    pub fn take(&mut self, now_ms: i64) -> bool {
        let elapsed = (now_ms - self.last_ms).max(0);
        self.last_ms = now_ms;
        #[allow(clippy::cast_precision_loss)]
        let refill = elapsed as f64 / 1000.0 * self.per_sec;
        self.tokens = (self.tokens + refill).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_block_within_the_window_then_expire() {
        let mut f = Failures::new(3, 1000);
        for t in 0..3 {
            assert!(!f.blocked("a", t));
            f.fail("a", t);
        }
        assert!(f.blocked("a", 10));
        assert!(!f.blocked("b", 10));
        assert!(f.blocked("a", 999));
        assert!(!f.blocked("a", 1001));
        f.fail("a", 1001);
        f.clear("a");
        assert!(!f.blocked("a", 1002));
    }

    #[test]
    fn a_bucket_allows_a_burst_then_its_rate() {
        let mut b = Bucket::new(3, 2, 0);
        assert!((0..3).all(|_| b.take(0)));
        assert!(!b.take(0));
        assert!(b.take(500));
        assert!(!b.take(500));
        assert!(b.take(10_000) && b.take(10_000) && b.take(10_000));
        assert!(!b.take(10_000));
    }
}
