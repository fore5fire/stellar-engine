//! Deterministic, fixed-step token-bucket rate limiting.
//!
//! The limiter never reads a wall clock. Call [`RateLimiter::advance`] with a
//! monotonically increasing logical step, then call [`RateLimiter::allow`] for
//! each request. Each allowed request consumes one token. A new key starts with
//! a full bucket at the current step; existing buckets refill lazily when next
//! used, so unused keys do not require per-step work.
//!
//! Refill rates are rational numbers of tokens per fixed step. Internally,
//! balances are scaled by the denominator and all arithmetic is integer-based,
//! which makes fractional rates exact and deterministic. Excess refill is
//! discarded at the burst capacity. Keys have independent buckets; hash-map
//! iteration order never participates in a decision.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;

/// Invalid token-bucket configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitConfigError {
    ZeroCapacity,
    ZeroRefillDenominator,
}

impl fmt::Display for RateLimitConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroCapacity => write!(f, "rate-limiter capacity must be greater than zero"),
            Self::ZeroRefillDenominator => {
                write!(
                    f,
                    "rate-limiter refill denominator must be greater than zero"
                )
            }
        }
    }
}

impl std::error::Error for RateLimitConfigError {}

/// Policy shared by every key in a [`RateLimiter`].
///
/// `refill_numerator / refill_denominator` is the number of tokens added per
/// fixed step. A zero numerator is valid and disables refill. The capacity is
/// the maximum burst size and the initial number of tokens for each new key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitConfig {
    capacity: u32,
    refill_numerator: u32,
    refill_denominator: u32,
}

impl RateLimitConfig {
    /// Construct a policy with an integer token capacity and rational refill.
    pub const fn new(
        capacity: u32,
        refill_numerator: u32,
        refill_denominator: u32,
    ) -> Result<Self, RateLimitConfigError> {
        if capacity == 0 {
            return Err(RateLimitConfigError::ZeroCapacity);
        }
        if refill_denominator == 0 {
            return Err(RateLimitConfigError::ZeroRefillDenominator);
        }
        Ok(Self {
            capacity,
            refill_numerator,
            refill_denominator,
        })
    }

    pub const fn capacity(self) -> u32 {
        self.capacity
    }

    pub const fn refill_numerator(self) -> u32 {
        self.refill_numerator
    }

    pub const fn refill_denominator(self) -> u32 {
        self.refill_denominator
    }

    fn capacity_scaled(self) -> u128 {
        u128::from(self.capacity) * u128::from(self.refill_denominator)
    }
}

/// An invalid logical-step transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitStepError {
    BackwardStep { last_step: u64, requested_step: u64 },
}

impl fmt::Display for RateLimitStepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackwardStep {
                last_step,
                requested_step,
            } => write!(
                f,
                "rate-limiter step moved backwards from {last_step} to {requested_step}"
            ),
        }
    }
}

impl std::error::Error for RateLimitStepError {}

/// One key's bucket, with its balance measured in `1 / denominator` tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TokenBucket {
    balance: u128,
    last_step: u64,
}

impl TokenBucket {
    fn new(config: RateLimitConfig, step: u64) -> Self {
        Self {
            balance: config.capacity_scaled(),
            last_step: step,
        }
    }

    fn refill(&mut self, config: RateLimitConfig, step: u64) {
        // `advance` rejects backwards steps, so this subtraction is safe.
        let elapsed = u128::from(step - self.last_step);
        let added = elapsed * u128::from(config.refill_numerator);
        self.balance = self
            .balance
            .saturating_add(added)
            .min(config.capacity_scaled());
        self.last_step = step;
    }

    fn try_acquire(&mut self, config: RateLimitConfig, step: u64) -> bool {
        self.refill(config, step);
        let cost = u128::from(config.refill_denominator);
        if self.balance < cost {
            return false;
        }
        self.balance -= cost;
        true
    }
}

/// A deterministic collection of independent token buckets keyed by `K`.
#[derive(Clone, Debug)]
pub struct RateLimiter<K> {
    config: RateLimitConfig,
    step: u64,
    buckets: HashMap<K, TokenBucket>,
}

impl<K: Eq + Hash> RateLimiter<K> {
    /// Construct a limiter at logical step zero with no keys allocated.
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            config,
            step: 0,
            buckets: HashMap::new(),
        }
    }

    /// Advance the logical clock, rejecting backwards transitions.
    ///
    /// Refill is lazy: advancing does not iterate over existing keys. Each key
    /// accounts for the elapsed steps the next time it is used.
    pub fn advance(&mut self, step: u64) -> Result<(), RateLimitStepError> {
        if step < self.step {
            return Err(RateLimitStepError::BackwardStep {
                last_step: self.step,
                requested_step: step,
            });
        }
        self.step = step;
        Ok(())
    }

    /// Return `true` to allow one request and `false` to deny it.
    ///
    /// A denied request does not consume a token, but it does account for
    /// refill elapsed up to the current step. Repeated requests at the same
    /// step therefore have exactly the same result as in any other run with
    /// the same operation sequence.
    pub fn allow(&mut self, key: K) -> bool {
        let config = self.config;
        let step = self.step;
        self.buckets
            .entry(key)
            .or_insert_with(|| TokenBucket::new(config, step))
            .try_acquire(config, step)
    }

    pub const fn current_step(&self) -> u64 {
        self.step
    }

    pub const fn config(&self) -> RateLimitConfig {
        self.config
    }

    /// Number of keys that have made at least one request.
    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(capacity: u32, numerator: u32, denominator: u32) -> RateLimitConfig {
        RateLimitConfig::new(capacity, numerator, denominator).unwrap()
    }

    #[test]
    fn burst_is_bounded_by_capacity() {
        let mut limiter = RateLimiter::new(config(2, 1, 1));

        assert!(limiter.allow("client"));
        assert!(limiter.allow("client"));
        assert!(!limiter.allow("client"));
        assert!(!limiter.allow("client"));

        limiter.advance(1).unwrap();
        assert!(limiter.allow("client"));
        assert!(!limiter.allow("client"));
    }

    #[test]
    fn refill_accumulates_fractional_tokens_over_fixed_steps() {
        // Half a token per step: one step is insufficient, two steps allow one.
        let mut limiter = RateLimiter::new(config(3, 1, 2));
        assert!(limiter.allow("client"));
        assert!(limiter.allow("client"));
        assert!(limiter.allow("client"));

        limiter.advance(1).unwrap();
        assert!(!limiter.allow("client"));
        limiter.advance(2).unwrap();
        assert!(limiter.allow("client"));
        limiter.advance(3).unwrap();
        assert!(!limiter.allow("client"));
        limiter.advance(4).unwrap();
        assert!(limiter.allow("client"));
    }

    #[test]
    fn refill_is_capped_at_the_burst_capacity() {
        let mut limiter = RateLimiter::new(config(2, 1, 1));
        assert!(limiter.allow("client"));
        assert!(limiter.allow("client"));

        limiter.advance(100).unwrap();
        assert!(limiter.allow("client"));
        assert!(limiter.allow("client"));
        assert!(!limiter.allow("client"));
    }

    #[test]
    fn keys_have_independent_buckets() {
        let mut limiter = RateLimiter::new(config(1, 1, 1));

        assert!(limiter.allow("alpha"));
        assert!(!limiter.allow("alpha"));
        assert!(limiter.allow("beta"));
        assert!(!limiter.allow("beta"));
        assert_eq!(limiter.bucket_count(), 2);

        limiter.advance(1).unwrap();
        assert!(limiter.allow("alpha"));
        assert!(limiter.allow("beta"));
    }

    #[test]
    fn identical_operation_sequences_are_deterministic() {
        let policy = config(2, 1, 3);
        let mut first = RateLimiter::new(policy);
        let mut second = RateLimiter::new(policy);
        let script = [
            (0, "alpha", true),
            (0, "alpha", true),
            (0, "alpha", false),
            (0, "beta", true),
            (1, "alpha", false),
            (2, "alpha", false),
            (3, "alpha", true),
            (4, "alpha", false),
            (20, "beta", true),
            (20, "beta", true),
            (20, "beta", false),
        ];

        for (step, key, expected) in script {
            first.advance(step).unwrap();
            second.advance(step).unwrap();
            assert_eq!(first.allow(key), expected);
            assert_eq!(second.allow(key), expected);
        }
    }

    #[test]
    fn invalid_configuration_and_backwards_steps_are_rejected() {
        assert_eq!(
            RateLimitConfig::new(0, 1, 1),
            Err(RateLimitConfigError::ZeroCapacity)
        );
        assert_eq!(
            RateLimitConfig::new(1, 1, 0),
            Err(RateLimitConfigError::ZeroRefillDenominator)
        );

        let mut limiter = RateLimiter::new(config(1, 1, 1));
        limiter.advance(5).unwrap();
        assert_eq!(
            limiter.advance(4),
            Err(RateLimitStepError::BackwardStep {
                last_step: 5,
                requested_step: 4,
            })
        );
        assert_eq!(limiter.current_step(), 5);
        assert!(limiter.allow("client"));
    }
}
