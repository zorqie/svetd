use rusty_link::AblLink;
pub use rusty_link::SessionState;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const MIN_BPM: f32 = 20.0;
pub const MAX_BPM: f32 = 300.0;

const TAP_RESET_MICROS: i64 = 2_500_000;
const MIN_TAPS: usize = 4;
const MAX_TAPS: usize = 8;
const EXTERNAL_BPM_EPSILON: f32 = 0.05;
const EXTERNAL_SYNC_DEBOUNCE: Duration = Duration::from_millis(50);
const TAP_QUANTUM: f64 = 1.0;

#[derive(Debug, Default)]
struct TapTempoState {
    taps: VecDeque<i64>,
}

impl TapTempoState {
    fn push_tap(&mut self, tap_micros: i64) -> Option<f32> {
        if let Some(&last) = self.taps.back() {
            if tap_micros <= last {
                return None;
            }
            if tap_micros - last > TAP_RESET_MICROS {
                self.taps.clear();
            }
        }
        self.taps.push_back(tap_micros);
        while self.taps.len() > MAX_TAPS {
            self.taps.pop_front();
        }
        if self.taps.len() < MIN_TAPS {
            return None;
        }
        let first = *self.taps.front()?;
        let last = *self.taps.back()?;
        let mean_interval = (last - first) as f64 / (self.taps.len() - 1) as f64;
        if mean_interval <= 0.0 {
            return None;
        }
        let bpm = (60_000_000.0 / mean_interval) as f32;
        Some(bpm.clamp(MIN_BPM, MAX_BPM))
    }
}

pub struct Timer {
    link: AblLink,
    beats_per_minute: f32,
    pending_tempo: Option<f32>,
    last_observed_bpm: f32,
    last_external_sync: Option<Instant>,
    tap_state: TapTempoState,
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
            pending_tempo: None,
            last_observed_bpm: 120.0,
            last_external_sync: None,
            tap_state: TapTempoState::default(),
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

    pub fn set_tempo(&mut self, bpm: f32) {
        let clamped = bpm.clamp(MIN_BPM, MAX_BPM);
        self.pending_tempo = Some(clamped);
        self.beats_per_minute = clamped;
        self.last_observed_bpm = clamped;
    }

    pub fn record_tap(&mut self) -> Option<f32> {
        let tap_micros = self.link.clock_micros();
        let mut session = SessionState::default();
        self.record_tap_at(tap_micros, &mut session)
    }

    pub fn record_tap_at(&mut self, tap_micros: i64, session: &mut SessionState) -> Option<f32> {
        let bpm = self.tap_state.push_tap(tap_micros)?;
        self.link.capture_app_session_state(session);
        let target_beat = session.beat_at_time(tap_micros, TAP_QUANTUM).ceil();
        session.set_tempo(bpm as f64, tap_micros);
        session.request_beat_at_time(target_beat, tap_micros, TAP_QUANTUM);
        self.link.commit_app_session_state(session);

        self.beats_per_minute = bpm;
        self.last_observed_bpm = bpm;
        self.pending_tempo = None;
        self.beat_progression = 40.0 + session.beat_at_time(tap_micros, 4.0) as f32;
        Some(bpm)
    }

    pub fn shutdown(&mut self) {
        self.link.enable(false);
    }

    /// Advance timer state from Ableton Link. Returns `Some(bpm)` only when an external Link
    /// peer changes tempo by more than `EXTERNAL_BPM_EPSILON` (debounced by 50 ms).
    pub fn tick(&mut self, session_state: &mut SessionState) -> Option<f32> {
        self.tick_at(session_state, Instant::now())
    }

    fn observe_external_bpm(&mut self, observed: f32, tick_now: Instant) -> Option<f32> {
        self.beats_per_minute = observed;
        if (observed - self.last_observed_bpm).abs() > EXTERNAL_BPM_EPSILON
            && self
                .last_external_sync
                .map_or(true, |prev| tick_now.duration_since(prev) >= EXTERNAL_SYNC_DEBOUNCE)
        {
            self.last_observed_bpm = observed;
            self.last_external_sync = Some(tick_now);
            Some(observed)
        } else {
            None
        }
    }

    pub fn tick_at(&mut self, session_state: &mut SessionState, tick_now: Instant) -> Option<f32> {
        if let Some(target) = self.pending_tempo.take() {
            self.link.capture_app_session_state(session_state);
            let now = self.link.clock_micros();
            session_state.set_tempo(target as f64, now);
            self.link.commit_app_session_state(session_state);
            self.beat_progression = 40.0 + session_state.beat_at_time(now, 4.0) as f32;
            let applied = session_state.tempo() as f32;
            self.beats_per_minute = applied;
            self.last_observed_bpm = applied;
            return None;
        }

        self.link.capture_app_session_state(session_state);
        let now = self.link.clock_micros();
        self.beat_progression = 40.0 + session_state.beat_at_time(now, 4.0) as f32;
        let observed = session_state.tempo() as f32;
        self.observe_external_bpm(observed, tick_now)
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

        t.set_tempo(140.0);
        assert!(t.tick(&mut session).is_none(), "local set_tempo must not echo back");
        assert!(
            (t.beats_per_minute() - 140.0).abs() < 1e-2,
            "Expected BPM ~140.0, got {}",
            t.beats_per_minute()
        );

        t.shutdown();
    }

    #[test]
    fn test_b098_tap_tempo_alignment_window_and_reset() {
        let mut t = Timer::default();
        // Disable Link LAN discovery so sibling tests / LAN peers cannot perturb assertions
        t.link.enable(false);
        let mut session = SessionState::default();
        t.tick(&mut session);
        let now_us = t.link.clock_micros();
        // Anchor synthetic tap timestamps in the past so every commit stays <= now_us
        let base_us = now_us - 12_000_000;
        t.link.capture_app_session_state(&mut session);
        let tap1_beat_prog = 40.0 + session.beat_at_time(base_us, 4.0) as f32;

        // Taps 1..3 return None and leave BPM untouched
        assert_eq!(t.record_tap_at(base_us, &mut session), None);
        assert_eq!(t.record_tap_at(base_us + 500_000, &mut session), None);
        assert_eq!(t.record_tap_at(base_us + 1_000_000, &mut session), None);
        assert!((t.beats_per_minute() - 120.0).abs() < 1e-2);

        // Tap 4 @ 500 ms -> 120.0 BPM, beat-aligned at tap4, shortest-path phase snap
        let tap4 = base_us + 1_500_000;
        t.link.capture_app_session_state(&mut session);
        let pre_tap4_beat_prog = 40.0 + session.beat_at_time(tap4, 4.0) as f32;
        let bpm4 = t.record_tap_at(tap4, &mut session).expect("4th tap commits BPM");
        assert!((bpm4 - 120.0).abs() < 1e-2, "Expected 120.0, got {}", bpm4);
        assert!(
            t.beat_progression() > tap1_beat_prog + 2.0,
            "beat_progression must advance across the 4-tap window: {} -> {}",
            tap1_beat_prog,
            t.beat_progression()
        );
        assert!(
            (t.beat_progression() - pre_tap4_beat_prog).abs() <= 0.5 + 1e-2,
            "Link quantum=1.0 phase snap must stay within +/-0.5 beats: {} -> {}",
            pre_tap4_beat_prog,
            t.beat_progression()
        );
        let b1 = session.beat_at_time(tap4, 1.0);
        let dist1 = (b1 - b1.round()).abs();
        assert!(dist1 < 1e-2, "Expected integer beat at tap4, got {} (dist {})", b1, dist1);

        // Taps 5..8 refine rolling mean; tap 9+ slides window of 8 taps
        // Add 4 taps at 600 ms (100 BPM) to shift mean smoothly
        let mut cur = tap4;
        for _ in 0..4 {
            cur += 600_000;
            let b = t.record_tap_at(cur, &mut session).unwrap();
            assert!(b < 120.0 && b >= 100.0, "Expected rolling mean between 100..120, got {}", b);
        }
        // 3 more taps at 600 ms => all 8 taps spaced 600 ms => 100.0 BPM
        for _ in 0..3 {
            cur += 600_000;
            t.record_tap_at(cur, &mut session).unwrap();
        }
        assert!(
            (t.beats_per_minute() - 100.0).abs() < 1e-1,
            "Expected window mean ~100.0, got {}",
            t.beats_per_minute()
        );

        // Gap > 2.5 s resets history (total span 9.9 s < 12 s, all <= now_us)
        let after_gap = cur + 3_000_000;
        assert_eq!(t.record_tap_at(after_gap, &mut session), None);
        assert_eq!(t.record_tap_at(after_gap + 400_000, &mut session), None);
        assert_eq!(t.record_tap_at(after_gap + 800_000, &mut session), None);
        let bpm_fast = t
            .record_tap_at(after_gap + 1_200_000, &mut session)
            .expect("4th tap after reset commits");
        assert!((bpm_fast - 150.0).abs() < 1e-1, "Expected 150.0, got {}", bpm_fast);

        t.shutdown();
    }

    #[test]
    fn test_b098_bidirectional_bpm_detection_debounce_and_no_echo() {
        let mut t = Timer::default();
        t.link.enable(false);
        let mut session = SessionState::default();
        let t0 = Instant::now();

        // Local set_tempo does not echo back on tick_at
        t.set_tempo(138.0);
        assert_eq!(t.tick_at(&mut session, t0), None);
        assert!((t.beats_per_minute() - 138.0).abs() < 1e-1);

        // Sub-epsilon drift is ignored
        assert_eq!(t.observe_external_bpm(138.03, t0 + Duration::from_millis(10)), None);

        // External BPM change emits immediately, then debounces rapid changes within 50 ms
        let ext1 = t.observe_external_bpm(132.0, t0 + Duration::from_millis(10));
        assert!(ext1.is_some_and(|v| (v - 132.0).abs() < 1e-2), "Got {:?}", ext1);
        assert!((t.beats_per_minute() - 132.0).abs() < 1e-2);

        assert_eq!(
            t.observe_external_bpm(126.0, t0 + Duration::from_millis(30)),
            None,
            "Change within 50 ms debounce window must wait"
        );
        let ext2 = t.observe_external_bpm(126.0, t0 + Duration::from_millis(65));
        assert!(ext2.is_some_and(|v| (v - 126.0).abs() < 1e-2), "Got {:?}", ext2);

        // Local set_tempo resets last_observed_bpm so observing the same BPM does not echo
        t.set_tempo(145.0);
        assert_eq!(t.observe_external_bpm(145.0, t0 + Duration::from_millis(200)), None);

        t.shutdown();
    }
}
