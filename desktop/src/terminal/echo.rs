//! Low-latency presentation for input, synchronized frames and isolated bursts.
use std::time::{Duration, Instant};

pub(super) enum Output {
    Queued,
    Drained,
    Synchronized,
}

#[derive(Default)]
pub(super) struct Echo {
    armed: Option<Instant>,
    submitted: Option<Instant>,
    last_output: Option<Instant>,
}

impl Echo {
    // Includes typical remote round trips. Later unrelated traffic should
    // return to the compositor's normal schedule, e.g. a silent ssh login.
    const MAX_AGE: Duration = Duration::from_millis(250);
    const INTERVAL: Duration = Duration::from_millis(6);

    pub fn arm(&mut self, now: Instant) {
        self.armed = Some(now);
    }

    pub fn ready(&mut self, now: Instant, output: Output) -> bool {
        // Ordinary output has no end-of-frame marker. Only expedite a
        // drained batch after a quiet interval. Keep coalescing a flood
        // even when the reader briefly runs ahead of the producer.
        let previous = self.last_output.replace(now);
        let boundary = match output {
            Output::Synchronized => true,
            Output::Queued => false,
            Output::Drained => previous.is_none_or(|at| now.duration_since(at) >= Self::INTERVAL),
        };
        let input = self
            .armed
            .take()
            .is_some_and(|at| now.duration_since(at) <= Self::MAX_AGE);
        if !(input || boundary)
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
        assert!(!echo.ready(t, Output::Queued));
        echo.arm(t);
        assert!(echo.ready(t + Duration::from_millis(1), Output::Queued));
        assert!(!echo.ready(t + Duration::from_millis(20), Output::Queued));
        echo.arm(t + Duration::from_millis(40));
        assert!(!echo.ready(t + Duration::from_millis(300), Output::Queued));
    }

    #[test]
    fn input_bursts_coalesce_and_share_the_input_budget() {
        let t = Instant::now();
        let mut echo = Echo::default();
        for frame in 0..60 {
            let now = t + Duration::from_micros(frame * 16_667);
            echo.arm(now);
            echo.arm(now);
            assert!(echo.ready(now, Output::Queued));
            assert!(!echo.ready(now, Output::Queued));
            let input = now + Duration::from_millis(1);
            echo.arm(input);
            assert!(!echo.ready(input, Output::Queued));
        }
    }

    #[test]
    fn synchronized_frames_share_the_echo_budget() {
        let t = Instant::now();
        let mut echo = Echo::default();
        assert!(echo.ready(t, Output::Synchronized));
        assert!(!echo.ready(t + Duration::from_millis(1), Output::Synchronized));
        echo.arm(t + Duration::from_millis(2));
        assert!(!echo.ready(t + Duration::from_millis(2), Output::Queued));
        assert!(!echo.ready(t + Duration::from_millis(6), Output::Queued));
        assert!(echo.ready(t + Duration::from_millis(6), Output::Synchronized));
    }

    #[test]
    fn spaced_output_can_present_but_backlog_and_continuous_output_coalesce() {
        let t = Instant::now();
        let mut echo = Echo::default();
        let at = |ms| t + Duration::from_millis(ms);
        assert!(echo.ready(t, Output::Drained));
        assert!(echo.ready(at(16), Output::Drained));
        assert!(!echo.ready(at(32), Output::Queued));
        for ms in 33..60 {
            assert!(!echo.ready(at(ms), Output::Drained));
        }
        assert!(echo.ready(at(60), Output::Synchronized));
        assert!(echo.ready(at(76), Output::Drained));
    }

    #[test]
    fn flood_cannot_bypass_rate_limit() {
        let t = Instant::now();
        let mut echo = Echo::default();
        for us in 0..13000 {
            let now = t + Duration::from_micros(us);
            echo.arm(now);
            assert_eq!(echo.ready(now, Output::Queued), us % 6000 == 0);
        }
    }
}
