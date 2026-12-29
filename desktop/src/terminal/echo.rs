//! One low-latency presentation per input or browser burst, never per PTY read.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Echo {
    armed: Option<Instant>,
    submitted: Option<Instant>,
}

impl Echo {
    // Includes typical remote round trips. Later unrelated traffic should
    // return to the compositor's normal schedule, e.g. a silent ssh login.
    const MAX_AGE: Duration = Duration::from_millis(250);
    const INTERVAL: Duration = Duration::from_millis(6);

    pub fn arm(&mut self, now: Instant) {
        self.armed = Some(now);
    }

    pub fn ready(&mut self, now: Instant) -> bool {
        let Some(armed) = self.armed.take() else {
            return false;
        };
        if now.duration_since(armed) > Self::MAX_AGE
            || self
                .submitted
                .is_some_and(|at| now.duration_since(at) < Self::INTERVAL)
        {
            return false;
        }
        self.submitted = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waits_for_input_and_consumes_the_first_reply_only() {
        let t = Instant::now();
        let mut echo = Echo::default();
        assert!(!echo.ready(t));
        echo.arm(t);
        assert!(echo.ready(t + Duration::from_millis(1)));
        assert!(!echo.ready(t + Duration::from_millis(20)));
        echo.arm(t + Duration::from_millis(40));
        assert!(!echo.ready(t + Duration::from_millis(300)));
    }

    #[test]
    fn browser_bursts_coalesce_and_share_the_input_budget() {
        let t = Instant::now();
        let mut echo = Echo::default();
        for frame in 0..60 {
            let now = t + Duration::from_micros(frame * 16_667);
            echo.arm(now);
            echo.arm(now);
            assert!(echo.ready(now));
            assert!(!echo.ready(now));
            let input = now + Duration::from_millis(1);
            echo.arm(input);
            assert!(!echo.ready(input));
        }
    }

    #[test]
    fn flood_cannot_bypass_rate_limit() {
        let t = Instant::now();
        let mut echo = Echo::default();
        for us in 0..13000 {
            let now = t + Duration::from_micros(us);
            echo.arm(now);
            assert_eq!(echo.ready(now), us % 6000 == 0);
        }
    }
}
