//! Bounded exponential retry timing for reconnect attempts after transport loss.

use std::time::Duration;

#[derive(Debug, Default)]
pub struct ReconnectPolicy {
    attempt: u32,
}

impl ReconnectPolicy {
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    /// Return the next delay, capped at eight seconds, for a new attempt.
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(5);
        self.attempt = self.attempt.saturating_add(1);
        Duration::from_millis(250_u64 << shift)
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

#[cfg(test)]
mod tests {
    use super::ReconnectPolicy;
    use std::time::Duration;

    #[test]
    fn backs_off_and_resets_after_reconnection() {
        let mut policy = ReconnectPolicy::default();
        assert_eq!(policy.next_delay(), Duration::from_millis(250));
        assert_eq!(policy.next_delay(), Duration::from_millis(500));
        assert_eq!(policy.next_delay(), Duration::from_secs(1));
        assert_eq!(policy.next_delay(), Duration::from_secs(2));
        assert_eq!(policy.next_delay(), Duration::from_secs(4));
        for _ in 0..5 {
            assert_eq!(policy.next_delay(), Duration::from_secs(8));
        }
        policy.reset();
        assert_eq!(policy.attempt(), 0);
        assert_eq!(policy.next_delay(), Duration::from_millis(250));
    }
}
