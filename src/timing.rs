use rusty_link::AblLink;
pub use rusty_link::SessionState;

pub struct Timer {
    link: AblLink,
    beats_per_minute: f32,
    previous_change_beats_per_minute: f32,
    pub change_beats_per_minute: f32,
    beat_progression: f32,
}

impl Default for Timer {
    fn default() -> Self {
        let link = AblLink::new(120.0);
        link.enable(true);
        link.enable_start_stop_sync(true);

        Self {
            link,
            beats_per_minute: 120.0,
            previous_change_beats_per_minute: 120.0,
            change_beats_per_minute: 120.0,
            beat_progression: 0.0,
        }
    }
}

impl Timer {
    pub fn beat_progression(&self) -> f32 {
        self.beat_progression
    }

    pub fn beats_per_minute(&self) -> f32 {
        self.beats_per_minute
    }

    pub fn shutdown(&mut self) {
        self.link.enable(false);
    }

    pub fn tick(&mut self, session_state: &mut SessionState) {
        self.set_link_values(session_state);
        self.get_link_values(session_state);
    }

    fn get_link_values(&mut self, session_state: &mut SessionState) {
        self.link.capture_app_session_state(session_state);
        let now = self.link.clock_micros();
        self.beat_progression = 40.0 + session_state.beat_at_time(now, 4.0) as f32;
        self.beats_per_minute = session_state.tempo() as f32;
    }

    fn set_link_values(&mut self, session_state: &mut SessionState) {
        if self.previous_change_beats_per_minute == self.change_beats_per_minute {
            self.previous_change_beats_per_minute = self.beats_per_minute;
            self.change_beats_per_minute = self.beats_per_minute;
            return;
        }

        self.link.capture_app_session_state(session_state);
        let now = self.link.clock_micros();
        session_state.set_tempo(self.change_beats_per_minute as f64, now);
        self.link.commit_app_session_state(session_state);
        self.previous_change_beats_per_minute = self.change_beats_per_minute;
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.link.enable(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn test_g52_timer_tick_nonblocking_and_reuses_session_state() {
        let mut t = Timer::default();
        let mut session = SessionState::default();

        let start = Instant::now();
        for _ in 0..50 {
            t.tick(&mut session);
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "Timer::tick must not sleep/throttle under lock (50 ticks took {:?})",
            elapsed
        );

        t.change_beats_per_minute = 140.0;
        t.tick(&mut session);
        assert!(
            (t.beats_per_minute() - 140.0).abs() < 1e-2,
            "Expected BPM ~140.0, got {}",
            t.beats_per_minute()
        );

        t.shutdown();
    }
}
