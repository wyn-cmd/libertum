//! Adaptive page sharpness: how many pixels a page bitmap gets while the writer scrolls.
//!
//! Pages in view are always rastered at the screen's full scale. The pages around them, which
//! the render worker prepares ahead of the scroll, are rastered at the screen's scale times a
//! *tier* factor and stretched (smoothed) until they scroll in and their sharp strips replace
//! them, so a lower tier costs fewer pixels to raster and upload.
//! The [`Governor`] watches how fast frames arrive while the view scrolls and picks the tier:
//!
//! | frame rate against the limit | tier |
//! |---|---|
//! | within 10% | [`Tier::Full`] (1) |
//! | more than 10% below | [`Tier::TwoThirds`] |
//! | more than 20% below | [`Tier::Half`] |
//! | more than 30% below | [`Tier::Third`] |
//!
//! The limit is the rate the frame cap actually delivers on the display (see
//! [`deliverable_fps`]), or the display's refresh rate with no cap; when neither is known it is
//! the best rate seen so far. The rate is sampled over [`WINDOW`] of continuous scrolling.
//!
//! Going down takes [`SLOW_WINDOWS`] slow samples in a row. Going back up takes
//! [`Governor::up_after`] samples in a row within [`NEAR_LIMIT_FPS`] of the limit, so a slow
//! patch caused by another program does not leave the pages blurred for good. A step up is a
//! probe: if the higher tier then fails, the wait before the next probe doubles (up to
//! [`MAX_UP_AFTER`]), and it returns to normal once a probe holds. That keeps a machine that
//! really cannot manage a tier from switching back and forth, which re-rasters the pages each time.
//!
//! The result is saved in the settings so later sessions start from it. [`Governor::reset`]
//! starts the search again from [`Tier::Full`] (used when the frame cap changes).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// How long each frame-rate sample lasts.
const WINDOW: Duration = Duration::from_millis(800);
/// A gap this long between frames means the scroll stopped: the sample is dropped.
const PAUSE: Duration = Duration::from_millis(150);
/// Slow samples in a row that lower the tier.
const SLOW_WINDOWS: u32 = 3;
/// Samples at the tier's rate (not slow) that finish the calibration.
const STABLE_WINDOWS: u32 = 4;
/// Samples dropped after a change of tier: the pages are being rastered again meanwhile.
const SETTLE_WINDOWS: u32 = 1;
/// A rate this many frames per second or fewer below the limit counts as holding it.
const NEAR_LIMIT_FPS: f32 = 2.0;
/// Samples in a row near the limit that raise the tier, normally.
const UP_AFTER: u32 = 4;
/// The longest that wait grows to after probes keep failing.
const MAX_UP_AFTER: u32 = 64;

/// How sharp page bitmaps are, as a fraction of the screen's resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Tier {
    #[default]
    Full,
    TwoThirds,
    Half,
    Third,
}

impl Tier {
    pub fn factor(self) -> f32 {
        match self {
            Self::Full => 1.0,
            Self::TwoThirds => 2.0 / 3.0,
            Self::Half => 0.5,
            Self::Third => 1.0 / 3.0,
        }
    }

    /// The tier for a frame rate this far below the limit (0.1 is 10% below).
    pub fn for_deficit(deficit: f32) -> Self {
        if deficit > 0.30 {
            Self::Third
        } else if deficit > 0.20 {
            Self::Half
        } else if deficit > 0.10 {
            Self::TwoThirds
        } else {
            Self::Full
        }
    }

    /// The next sharper tier.
    fn sharper(self) -> Self {
        match self {
            Self::Full | Self::TwoThirds => Self::Full,
            Self::Half => Self::TwoThirds,
            Self::Third => Self::Half,
        }
    }

    /// The tier as a percentage of full resolution, for display.
    pub fn percent(self) -> u32 {
        match self {
            Self::Full => 100,
            Self::TwoThirds => 67,
            Self::Half => 50,
            Self::Third => 33,
        }
    }

    /// The number saved in the settings.
    pub fn index(self) -> u8 {
        self as u8
    }

    pub fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Full,
            1 => Self::TwoThirds,
            2 => Self::Half,
            _ => Self::Third,
        }
    }
}

/// The tier the canvas and the render queue use, as f32 bits.
static FACTOR: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0

pub fn set_tier(tier: Tier) {
    FACTOR.store(tier.factor().to_bits(), Ordering::Relaxed);
}

/// The fraction of full resolution pages are rastered at now.
pub fn factor() -> f32 {
    f32::from_bits(FACTOR.load(Ordering::Relaxed))
}

/// The scale to raster and look up page strips at, given the screen's scale. The same
/// expression everywhere, so the render queue and the canvas agree on the cache key.
pub fn raster_scale(scale: f32) -> f32 {
    let factor = factor();
    if factor >= 1.0 {
        scale
    } else {
        (scale * factor * 100.0).round() / 100.0
    }
}

/// Measures the frame rate over windows of continuous scrolling.
#[derive(Debug, Clone, Default)]
pub struct Sampler {
    window_start: Option<Instant>,
    last_frame: Option<Instant>,
    frames: u32,
}

impl Sampler {
    /// Forgets the sample in progress (the scroll stopped, or something else was busy).
    pub fn pause(&mut self) {
        *self = Self::default();
    }

    /// Records a frame; returns the rate in frames per second when a window has just closed.
    pub fn frame(&mut self, now: Instant) -> Option<f32> {
        if let Some(last) = self.last_frame
            && now.saturating_duration_since(last) > PAUSE
        {
            self.pause();
        }
        self.last_frame = Some(now);
        let Some(start) = self.window_start else {
            self.window_start = Some(now);
            self.frames = 0;
            return None;
        };
        self.frames += 1;
        let elapsed = now.saturating_duration_since(start);
        if elapsed < WINDOW {
            return None;
        }
        let rate = self.frames as f32 / elapsed.as_secs_f32();
        self.window_start = Some(now);
        self.frames = 0;
        Some(rate)
    }
}

/// The rate a frame cap of `cap` actually delivers on a display refreshing at `display` Hz.
///
/// A frame goes out on a vsync, and the cap holds back any frame sooner than 90% of its interval
/// after the last, so the rate is the display's divided by a whole number: 90 on a 144 Hz screen
/// lands on every second vsync (72), 60 on 144 Hz on every third (48). Without a known display
/// the cap is taken at its word.
pub fn deliverable_fps(cap: u32, display: Option<f32>) -> f32 {
    let cap = cap.max(1) as f32;
    match display.filter(|hz| *hz > 1.0) {
        Some(hz) => {
            let vsyncs = (hz * 0.9 / cap - 1e-3).ceil().max(1.0);
            hz / vsyncs
        }
        None => cap,
    }
}

/// What a sample changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Update {
    pub tier: Tier,
    pub calibrated: bool,
}

#[derive(Debug, Clone)]
pub struct Governor {
    tier: Tier,
    calibrated: bool,
    sampler: Sampler,
    /// Windows still to drop after a change of tier.
    settle: u32,
    /// Windows in a row slower than the tier allows.
    slow: u32,
    /// Windows in a row that were not.
    stable: u32,
    /// Windows in a row within [`NEAR_LIMIT_FPS`] of the limit below full resolution.
    near: u32,
    /// Windows in a row near the limit that raise the tier (grows when probes fail).
    up_after: u32,
    /// The last change was a step up that has not yet held.
    probing: bool,
    /// The best rate seen, the limit when none is known.
    best: f32,
}

impl Governor {
    /// `saved` is the tier from the settings; `None` is a first run.
    pub fn new(saved: Option<Tier>) -> Self {
        Self {
            tier: saved.unwrap_or_default(),
            calibrated: saved.is_some(),
            sampler: Sampler::default(),
            settle: 0,
            slow: 0,
            stable: 0,
            near: 0,
            up_after: UP_AFTER,
            probing: false,
            best: 0.0,
        }
    }

    pub fn tier(&self) -> Tier {
        self.tier
    }

    #[cfg(test)]
    pub fn calibrated(&self) -> bool {
        self.calibrated
    }

    /// Starts the search again from full resolution.
    pub fn reset(&mut self) {
        self.tier = Tier::Full;
        self.calibrated = false;
        self.settle = SETTLE_WINDOWS;
        self.slow = 0;
        self.stable = 0;
        self.near = 0;
        self.up_after = UP_AFTER;
        self.probing = false;
        self.best = 0.0;
        self.sampler.pause();
    }

    /// Forgets the sample in progress (the scroll stopped, or something else was busy).
    pub fn pause(&mut self) {
        self.sampler.pause();
    }

    /// Records a frame drawn while the view was scrolling. `limit` is the most frames per second
    /// the frame cap and the display allow, if either is known.
    pub fn frame(&mut self, now: Instant, limit: Option<f32>) -> Option<Update> {
        let rate = self.sampler.frame(now)?;
        self.window(rate, limit)
    }

    /// Judges one window's frame rate.
    fn window(&mut self, rate: f32, limit: Option<f32>) -> Option<Update> {
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        self.best = self.best.max(rate);
        let limit = limit.filter(|l| *l > 1.0).unwrap_or(self.best);
        let deficit = (1.0 - rate / limit).max(0.0);
        let target = Tier::for_deficit(deficit);
        let before = Update {
            tier: self.tier,
            calibrated: self.calibrated,
        };
        if target > self.tier {
            self.stable = 0;
            self.near = 0;
            self.slow += 1;
            if self.slow >= SLOW_WINDOWS {
                if self.probing {
                    // The step up did not hold: wait longer before trying again.
                    self.up_after = (self.up_after * 2).min(MAX_UP_AFTER);
                    self.probing = false;
                }
                self.tier = target;
                self.slow = 0;
                self.settle = SETTLE_WINDOWS;
            }
        } else {
            self.slow = 0;
            self.stable += 1;
            if self.stable >= STABLE_WINDOWS {
                self.calibrated = true;
                if self.probing {
                    self.probing = false;
                    self.up_after = UP_AFTER;
                }
            }
            if self.tier > Tier::Full && rate >= limit - NEAR_LIMIT_FPS {
                self.near += 1;
            } else {
                self.near = 0;
            }
            if self.near >= self.up_after {
                self.tier = self.tier.sharper();
                self.near = 0;
                self.stable = 0;
                self.probing = true;
                self.settle = SETTLE_WINDOWS;
            }
        }
        let after = Update {
            tier: self.tier,
            calibrated: self.calibrated,
        };
        (after != before).then_some(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `seconds` of scrolling at `fps`, returning the last update.
    fn run(
        g: &mut Governor,
        start: Instant,
        seconds: f32,
        fps: f32,
        limit: Option<f32>,
    ) -> Vec<Update> {
        let mut out = Vec::new();
        let frames = (seconds * fps) as u32;
        for i in 0..=frames {
            let at = start + Duration::from_secs_f32(i as f32 / fps);
            if let Some(u) = g.frame(at, limit) {
                out.push(u);
            }
        }
        out
    }

    #[test]
    fn a_cap_delivers_the_display_divided_by_a_whole_number() {
        assert_eq!(deliverable_fps(90, Some(144.0)), 72.0);
        assert_eq!(deliverable_fps(60, Some(144.0)), 48.0);
        assert_eq!(deliverable_fps(72, Some(144.0)), 72.0);
        assert_eq!(deliverable_fps(144, Some(144.0)), 144.0);
        assert_eq!(deliverable_fps(60, Some(120.0)), 60.0);
        assert_eq!(deliverable_fps(60, Some(90.0)), 45.0);
        assert_eq!(deliverable_fps(90, Some(90.0)), 90.0);
        assert_eq!(deliverable_fps(90, Some(60.0)), 60.0);
        assert_eq!(deliverable_fps(30, Some(60.0)), 30.0);
        assert_eq!(deliverable_fps(60, None), 60.0);
    }

    #[test]
    fn deficits_pick_the_tiers() {
        assert_eq!(Tier::for_deficit(0.0), Tier::Full);
        assert_eq!(Tier::for_deficit(0.10), Tier::Full);
        assert_eq!(Tier::for_deficit(0.11), Tier::TwoThirds);
        assert_eq!(Tier::for_deficit(0.21), Tier::Half);
        assert_eq!(Tier::for_deficit(0.31), Tier::Third);
        assert_eq!(Tier::from_index(Tier::Half.index()), Tier::Half);
    }

    #[test]
    fn a_machine_at_the_limit_stays_full_and_finishes_calibrating() {
        let mut g = Governor::new(None);
        let updates = run(&mut g, Instant::now(), 4.0, 90.0, Some(90.0));
        assert_eq!(g.tier(), Tier::Full);
        assert!(g.calibrated());
        assert_eq!(updates.last().map(|u| u.calibrated), Some(true));
    }

    #[test]
    fn a_slow_machine_steps_down_after_three_slow_samples() {
        let mut g = Governor::new(None);
        let t0 = Instant::now();
        // 45 of 90 fps is 50% below: the third tier, but not before three 0.8 s samples.
        run(&mut g, t0, 1.7, 45.0, Some(90.0));
        assert_eq!(g.tier(), Tier::Full);
        run(&mut g, t0 + Duration::from_secs(3), 3.0, 45.0, Some(90.0));
        assert_eq!(g.tier(), Tier::Third);
    }

    /// Judges `n` samples at `rate` directly.
    fn samples(g: &mut Governor, n: u32, rate: f32, limit: f32) {
        for _ in 0..n {
            g.window(rate, Some(limit));
        }
    }

    #[test]
    fn it_steps_back_up_once_the_limit_is_reliably_held() {
        let mut g = Governor::new(Some(Tier::Third));
        // The first sample after a reset is dropped; then four near the limit: one step up.
        samples(&mut g, UP_AFTER, 89.0, 90.0);
        assert_eq!(g.tier(), Tier::Half);
        // More than 2 fps short does not count.
        let mut g = Governor::new(Some(Tier::Third));
        samples(&mut g, 20, 87.0, 90.0);
        assert_eq!(g.tier(), Tier::Third);
    }

    #[test]
    fn a_failed_probe_makes_the_next_one_wait_longer() {
        let mut g = Governor::new(Some(Tier::Third));
        samples(&mut g, UP_AFTER, 90.0, 90.0);
        assert_eq!(g.tier(), Tier::Half);
        // The step up fails: Half is not held (rate far below the limit).
        samples(&mut g, SETTLE_WINDOWS + SLOW_WINDOWS, 55.0, 90.0);
        assert_eq!(g.tier(), Tier::Third);
        // Four near-limit samples are no longer enough...
        samples(&mut g, UP_AFTER, 90.0, 90.0);
        assert_eq!(g.tier(), Tier::Third);
        // ...but twice as many are (one more sample is dropped as the tier settles).
        samples(&mut g, UP_AFTER + 1, 90.0, 90.0);
        assert_eq!(g.tier(), Tier::Half);
    }

    #[test]
    fn full_resolution_is_the_top() {
        let mut g = Governor::new(Some(Tier::Full));
        samples(&mut g, 30, 90.0, 90.0);
        assert_eq!(g.tier(), Tier::Full);
    }

    #[test]
    fn one_dip_does_not_change_a_calibrated_tier() {
        let mut g = Governor::new(Some(Tier::Full));
        samples(&mut g, SLOW_WINDOWS - 1, 40.0, 90.0);
        samples(&mut g, 10, 90.0, 90.0);
        assert_eq!(g.tier(), Tier::Full);
    }

    #[test]
    fn a_pause_drops_the_sample() {
        let mut g = Governor::new(None);
        let t0 = Instant::now();
        g.frame(t0, Some(90.0));
        g.frame(t0 + Duration::from_millis(100), Some(90.0));
        assert!(
            g.frame(t0 + Duration::from_millis(700), Some(90.0))
                .is_none()
        );
        assert_eq!(g.tier(), Tier::Full);
    }

    #[test]
    fn without_a_known_limit_the_best_rate_is_the_limit() {
        let mut g = Governor::new(Some(Tier::Full));
        g.window(100.0, None);
        for _ in 0..SLOW_WINDOWS {
            g.window(60.0, None);
        }
        assert_eq!(g.tier(), Tier::Third);
    }

    #[test]
    fn reset_starts_again_from_full() {
        let mut g = Governor::new(Some(Tier::Half));
        g.reset();
        assert_eq!(g.tier(), Tier::Full);
        assert!(!g.calibrated());
    }

    #[test]
    fn raster_scale_follows_the_tier() {
        set_tier(Tier::Half);
        assert!((raster_scale(1.5) - 0.75).abs() < 0.01);
        set_tier(Tier::Full);
        assert_eq!(raster_scale(1.5), 1.5);
    }
}
