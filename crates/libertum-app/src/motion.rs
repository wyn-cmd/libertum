//! How the page moves: wheel glides, trackpad scrolling and flings.
//!
//! [`Motion`] is the scroll position plus whatever is still carrying it on, and
//! [`Motion::step`] advances it by one frame. The app owns it, and shares it with the canvas
//! through [`LiveScroll`]: while the page moves the canvas steps it on every frame and redraws
//! itself, and only tells the app when other pages come into view, ten times a second, and when
//! the page comes to rest. A message rebuilds the toolbar and the sidebar, so sending one per
//! frame made up about a fifth of the cost of scrolling.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The longest the app goes without hearing from a moving canvas.
const SYNC_EVERY: Duration = Duration::from_millis(100);

/// How quickly a wheel glide closes the distance left, per second: about 86% of it in the
/// first 100 ms and all but a pixel of a notch within a quarter of a second. Fast enough to
/// feel direct, slow enough that the eye can follow the text.
pub const SCROLL_GLIDE_RATE: f32 = 20.0;

/// Trackpad inertia. Events closer together than the window are one gesture; the page is
/// carried on once none has arrived for the idle time; the velocity decays by this rate per
/// second (about a sixth of a second to halve; the page travels speed / rate in all); and it
/// ends below the minimum speed. The cap stops one noisy event from launching the page; it was 12,000 px/s and is now 24,000, so a hard flick travels twice as far.
const FLING_SAMPLE_WINDOW: f32 = 0.1;
/// The frame clock keeps running this long (seconds) after the last trackpad event, so a
/// gesture is drawn on every vsync; after it the window goes back to redrawing only on change.
const TRACKPAD_ACTIVE: f32 = 0.1;
const FLING_IDLE: f32 = 0.04;
const FLING_DECAY_RATE: f32 = 4.0;
/// How much the newest event counts in the velocity (the rest is what came before). High, so
/// a finger that slows down or stops is read as slow, not as the fast motion before it.
const FLING_RECENT_WEIGHT: f32 = 0.8;
/// Below this the finger was moving too slowly to mean a flick, so the page just stops.
pub const FLING_MIN_SPEED: f32 = 300.0;
/// The glide ends below this speed (under a pixel per frame), and below `FLING_TAIL_SPEED`
/// it brakes progressively harder, up to `FLING_TAIL_BRAKE` more per second, so it eases out
/// instead of stopping from a speed the eye can see.
const FLING_STOP_SPEED: f32 = 10.0;
const FLING_TAIL_SPEED: f32 = 500.0;
const FLING_TAIL_BRAKE: f32 = 8.0;
const FLING_MAX_SPEED: f32 = 24_000.0;

/// `LIBERTUM_SCROLLTRACE=1`: print every trackpad event and glide frame with a timestamp, to
/// see whether a stuttering fling comes from late input or from uneven frames.
fn scroll_trace(at: Instant, what: &str) {
    use std::sync::OnceLock;
    static ON: OnceLock<(bool, Instant)> = OnceLock::new();
    let (on, start) = *ON.get_or_init(|| (std::env::var_os("LIBERTUM_SCROLLTRACE").is_some(), at));
    if on {
        eprintln!(
            "[scroll {:>8.1}ms] {what}",
            at.saturating_duration_since(start).as_secs_f32() * 1000.0
        );
    }
}

/// The scroll position and what is still moving it, in physical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Motion {
    pub scroll: (f32, f32),
    /// Distance a mouse wheel asked for that is not travelled yet.
    pub pending: (f32, f32),
    /// Trackpad inertia, physical pixels per second.
    pub fling: (f32, f32),
    /// The fling was launched and is easing out.
    pub gliding: bool,
    /// When the last trackpad event arrived.
    pub trackpad_at: Option<Instant>,
    /// Trackpad movement received since the last frame.
    pub queued: (f32, f32),
    pub last_frame: Option<Instant>,
}

impl Motion {
    /// The page has somewhere to go, or a trackpad gesture is in progress.
    pub fn moving(&self, now: Instant) -> bool {
        self.pending != (0.0, 0.0) || self.fling != (0.0, 0.0) || self.trackpad_active(now)
    }

    /// Movement is queued for the next frame, or a trackpad event arrived within
    /// [`TRACKPAD_ACTIVE`].
    pub fn trackpad_active(&self, now: Instant) -> bool {
        self.queued != (0.0, 0.0)
            || self
                .trackpad_at
                .is_some_and(|at| now.saturating_duration_since(at).as_secs_f32() < TRACKPAD_ACTIVE)
    }

    /// Takes one wheel event of `delta` physical pixels. `stepped` is a mouse wheel's notch, which
    /// the page glides to; otherwise it is a trackpad, which it follows exactly. An empty
    /// trackpad event means the fingers lifted.
    pub fn wheel(&mut self, delta: (f32, f32), stepped: bool, now: Instant, max: (f32, f32)) {
        if stepped {
            // Notches add up, so spinning faster scrolls faster, and the total is always exactly
            // what the wheel asked for.
            if self.pending == (0.0, 0.0) {
                self.last_frame = Some(now);
            }
            self.fling = (0.0, 0.0);
            self.queued = (0.0, 0.0);
            // A notch the other way cancels what is left instead of fighting it.
            let add = |pending: f32, delta: f32| {
                if pending != 0.0 && delta != 0.0 && pending.signum() != delta.signum() {
                    delta
                } else {
                    pending + delta
                }
            };
            self.pending = (add(self.pending.0, delta.0), add(self.pending.1, delta.1));
            self.trim_pending(max);
            return;
        }
        if delta == (0.0, 0.0) {
            // If a finger was moving a moment ago, carry on now rather than after the idle wait,
            // which showed as a stop and a jump.
            let recent = self.trackpad_at.is_some_and(|at| {
                now.saturating_duration_since(at).as_secs_f32() < FLING_SAMPLE_WINDOW
            });
            scroll_trace(
                now,
                &format!("lift recent={recent} fling_y={:.0}", self.fling.1),
            );
            if recent && self.fling != (0.0, 0.0) {
                self.trackpad_at = now.checked_sub(Duration::from_secs_f32(FLING_IDLE));
            }
            return;
        }
        scroll_trace(
            now,
            &format!(
                "event dx={:.1} dy={:.1} fling_y={:.0}",
                delta.0, delta.1, self.fling.1
            ),
        );
        // The frame clock was not running if no gesture was in progress: time the first frame
        // from this event.
        let clock_was_off = !self.trackpad_active(now);
        self.pending = (0.0, 0.0);
        // Queued, not applied: the next frame moves the page by everything that arrived since
        // the last one.
        self.queued.0 += delta.0;
        self.queued.1 += delta.1;
        self.track_fling(now, delta);
        if clock_was_off || self.last_frame.is_none() {
            self.last_frame = Some(now);
        }
    }

    /// Advances the page to `now`, inside `0..=max`.
    pub fn step(&mut self, now: Instant, max: (f32, f32)) {
        let skew_behind = self.last_frame.is_some_and(|last| last > now);
        let mut dt = self
            .last_frame
            .map_or(0.0, |last| {
                now.saturating_duration_since(last).as_secs_f32()
            })
            .clamp(0.0, 0.05);
        self.last_frame = Some(now);
        if self.queued != (0.0, 0.0) {
            self.scroll.0 += self.queued.0;
            self.scroll.1 += self.queued.1;
            self.queued = (0.0, 0.0);
            self.clamp(max);
        }
        self.fling_step(now, dt, max);
        if self.pending == (0.0, 0.0) {
            return;
        }
        // A refresh-slot timestamp can sit a few milliseconds behind the `Instant::now()`
        // stamped when the wheel notch arrived. Take a small first step instead of stalling
        // the whole frame.
        if dt == 0.0 {
            if skew_behind {
                dt = 1.0 / 120.0;
            } else {
                return;
            }
        }
        let fraction = 1.0 - (-SCROLL_GLIDE_RATE * dt).exp();
        let step = |pending: f32| {
            // The last physical pixel is taken in one go rather than approached forever.
            if pending.abs() <= 1.0 {
                pending
            } else {
                pending * fraction
            }
        };
        let (sx, sy) = (step(self.pending.0), step(self.pending.1));
        self.scroll.0 += sx;
        self.scroll.1 += sy;
        self.pending = (self.pending.0 - sx, self.pending.1 - sy);
        self.trim_pending(max);
        self.clamp(max);
    }

    fn clamp(&mut self, max: (f32, f32)) {
        self.scroll = (
            self.scroll.0.clamp(0.0, max.0),
            self.scroll.1.clamp(0.0, max.1),
        );
    }

    /// Updates the finger's velocity from one trackpad event that moved the view by `moved`
    /// physical pixels. Events close together are averaged (recent motion counts most); one
    /// after a pause starts afresh, and so ends any fling that was carrying the page.
    pub fn track_fling(&mut self, now: Instant, moved: (f32, f32)) {
        let gap = self
            .trackpad_at
            .map(|at| now.saturating_duration_since(at).as_secs_f32());
        self.trackpad_at = Some(now);
        self.gliding = false;
        match gap {
            Some(gap) if gap < FLING_SAMPLE_WINDOW => {
                let gap = gap.max(0.004);
                let blend = |old: f32, moved: f32| {
                    let speed = (moved / gap).clamp(-FLING_MAX_SPEED, FLING_MAX_SPEED);
                    old * (1.0 - FLING_RECENT_WEIGHT) + speed * FLING_RECENT_WEIGHT
                };
                self.fling = (blend(self.fling.0, moved.0), blend(self.fling.1, moved.1));
            }
            _ => self.fling = (0.0, 0.0),
        }
    }

    /// Carries the page on after the trackpad's events stop: the velocity measured while the
    /// fingers moved decays exponentially, so the page glides a little and slows to rest.
    pub fn fling_step(&mut self, now: Instant, dt: f32, max: (f32, f32)) {
        if self.fling == (0.0, 0.0) {
            self.gliding = false;
            return;
        }
        let idle = self
            .trackpad_at
            .is_none_or(|at| now.saturating_duration_since(at).as_secs_f32() >= FLING_IDLE);
        if !idle {
            // Still being driven by the fingers: nothing to add yet.
            return;
        }
        let speed = self.fling.0.hypot(self.fling.1);
        // Whether the finger meant a flick is judged once, at launch.
        if !self.gliding && speed < FLING_MIN_SPEED {
            self.fling = (0.0, 0.0);
            return;
        }
        self.gliding = true;
        // Nearly still: end quietly. At this speed a frame moves well under a pixel, so
        // nothing visible is cut short.
        if speed < FLING_STOP_SPEED {
            self.fling = (0.0, 0.0);
            self.gliding = false;
            return;
        }
        // The slower the page, the harder it brakes, so the tail eases to rest in a fraction
        // of a second instead of crawling on, or stopping from a speed you can still see.
        let slow = 1.0 - (speed / FLING_TAIL_SPEED).min(1.0);
        let rate = FLING_DECAY_RATE + FLING_TAIL_BRAKE * slow * slow;
        // Distance over this frame is the integral of an exponential decay, so the glide does
        // not depend on the frame rate.
        let decay = (-rate * dt).exp();
        let travel = (1.0 - decay) / rate;
        scroll_trace(
            now,
            &format!(
                "glide dt={:.1}ms speed={speed:.0} moved={:.1}",
                dt * 1000.0,
                self.fling.1 * travel
            ),
        );
        self.scroll.0 += self.fling.0 * travel;
        self.scroll.1 += self.fling.1 * travel;
        self.fling = (self.fling.0 * decay, self.fling.1 * decay);
        let (max_x, max_y) = max;
        if self.scroll.0 <= 0.0 || self.scroll.0 >= max_x {
            self.fling.0 = 0.0;
        }
        if self.scroll.1 <= 0.0 || self.scroll.1 >= max_y {
            self.fling.1 = 0.0;
        }
        self.clamp(max);
    }

    /// Drops the part of the pending distance that lies past the document's edges, so the
    /// glide stops at the edge instead of running frames against it.
    fn trim_pending(&mut self, max: (f32, f32)) {
        let (max_x, max_y) = max;
        let trim = |at: f32, pending: f32, max: f32| (at + pending).clamp(0.0, max.max(0.0)) - at;
        self.pending = (
            trim(self.scroll.0, self.pending.0, max_x),
            trim(self.scroll.1, self.pending.1, max_y),
        );
        if self.pending.0.abs() < 0.01 {
            self.pending.0 = 0.0;
        }
        if self.pending.1.abs() < 0.01 {
            self.pending.1 = 0.0;
        }
    }
}

#[derive(Default)]
struct Shared {
    motion: Motion,
    /// The app has published a position; before that the canvas shows the one it was built with.
    published: bool,
    /// The canvas moved the page since the app last looked.
    moved: bool,
    /// When the canvas drew the frames the app has not heard about.
    frames: Vec<Instant>,
    synced: Option<Instant>,
}

/// The scroll motion shared by the app and the canvas. Both run on the UI thread, so the lock is
/// never contended.
#[derive(Default)]
pub struct LiveScroll(Mutex<Shared>);

/// What the canvas does about a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStep {
    /// The page is at rest.
    Still,
    /// Keep drawing frames.
    Moving,
    /// The app must hear about it: the page came to rest, or a while has passed.
    Sync,
}

impl LiveScroll {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The app's position after a message, which replaces whatever the canvas had.
    pub fn publish(&self, motion: Motion) {
        let mut shared = self.lock();
        shared.motion = motion;
        shared.published = true;
        shared.moved = false;
        shared.frames.clear();
        shared.synced = Some(Instant::now());
    }

    /// What the canvas did since the last [`publish`](Self::publish), if it moved the page.
    pub fn take(&self) -> Option<(Motion, Vec<Instant>)> {
        let mut shared = self.lock();
        std::mem::take(&mut shared.moved)
            .then(|| (shared.motion, std::mem::take(&mut shared.frames)))
    }

    pub fn scroll(&self) -> Option<(f32, f32)> {
        let shared = self.lock();
        shared.published.then_some(shared.motion.scroll)
    }

    /// Moves the page directly during a scrollbar drag without rebuilding the whole UI on
    /// every pointer move. Returns `None` if no position has been published yet, otherwise
    /// `Some(due)` telling whether [`SYNC_EVERY`] has elapsed since the last sync.
    pub fn drag_to(&self, scroll: (f32, f32), now: Instant) -> Option<bool> {
        let mut shared = self.lock();
        if !shared.published {
            return None;
        }
        shared.motion.scroll = scroll;
        shared.motion.pending = (0.0, 0.0);
        shared.motion.queued = (0.0, 0.0);
        shared.motion.fling = (0.0, 0.0);
        shared.motion.gliding = false;
        shared.motion.trackpad_at = None;
        shared.motion.last_frame = None;
        shared.moved = true;
        let due = shared
            .synced
            .is_none_or(|at| now.saturating_duration_since(at) >= SYNC_EVERY);
        Some(due)
    }

    /// A wheel event while the page already moves. Returns false when it is at rest: the app then
    /// has to hear of it (it closes menus, and a benchmark run refuses it).
    pub fn wheel(&self, delta: (f32, f32), stepped: bool, now: Instant, max: (f32, f32)) -> bool {
        let mut shared = self.lock();
        if !shared.published || !shared.motion.moving(now) {
            return false;
        }
        shared.motion.wheel(delta, stepped, now, max);
        shared.moved = true;
        true
    }

    /// Moves the page on for the frame drawn at `now`. Asking again for the same frame (a redraw
    /// that rebuilt the interface) does not move it twice.
    pub fn frame(&self, now: Instant, max: (f32, f32)) -> FrameStep {
        let mut shared = self.lock();
        if !shared.published || !shared.motion.moving(now) {
            return FrameStep::Still;
        }
        if shared.motion.last_frame == Some(now) {
            return FrameStep::Moving;
        }
        shared.motion.step(now, max);
        shared.moved = true;
        shared.frames.push(now);
        let due = shared
            .synced
            .is_none_or(|at| now.saturating_duration_since(at) >= SYNC_EVERY);
        if due || !shared.motion.moving(now) {
            FrameStep::Sync
        } else {
            FrameStep::Moving
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: (f32, f32) = (0.0, 10_000.0);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_canvas_carries_a_wheel_notch_to_its_end_and_syncs() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.wheel((0.0, 300.0), true, start, MAX);
        let live = LiveScroll::default();
        live.publish(motion);
        let mut now = start;
        let mut last = FrameStep::Still;
        for _ in 0..200 {
            now += ms(16);
            let step = live.frame(now, MAX);
            if step == FrameStep::Still {
                break;
            }
            last = step;
        }
        assert_eq!(last, FrameStep::Sync, "coming to rest reaches the app");
        let (motion, frames) = live.take().expect("the canvas moved the page");
        assert!((motion.scroll.1 - 300.0).abs() < 0.1, "{motion:?}");
        assert!(frames.len() > 5);
        assert!(live.take().is_none(), "taken once");
    }

    #[test]
    fn the_same_frame_never_moves_the_page_twice() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.wheel((0.0, 300.0), true, start, MAX);
        let live = LiveScroll::default();
        live.publish(motion);
        live.frame(start + ms(16), MAX);
        let once = live.scroll();
        live.frame(start + ms(16), MAX);
        assert_eq!(live.scroll(), once);
    }

    #[test]
    fn a_page_at_rest_leaves_the_wheel_to_the_app() {
        let live = LiveScroll::default();
        let now = Instant::now();
        assert!(
            !live.wheel((0.0, 30.0), false, now, MAX),
            "nothing published"
        );
        live.publish(Motion::default());
        assert!(!live.wheel((0.0, 30.0), false, now, MAX), "at rest");
        assert_eq!(live.frame(now, MAX), FrameStep::Still);
        assert!(live.take().is_none());
    }

    #[test]
    fn wheel_notch_moves_even_when_frame_slot_is_behind_event_time() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.wheel((0.0, 200.0), true, start + ms(5), MAX);
        motion.step(start, MAX);
        assert!(
            motion.scroll.1 > 0.0,
            "first wheel frame should advance instead of stalling on dt == 0"
        );
    }

    #[test]
    fn scrollbar_drag_updates_live_scroll_and_clears_inertia() {
        let start = Instant::now();
        let mut motion = Motion::default();
        motion.wheel((0.0, 300.0), true, start, MAX);
        let live = LiveScroll::default();
        live.publish(motion);
        assert_eq!(live.drag_to((0.0, 1200.0), start), Some(false));
        assert_eq!(live.scroll(), Some((0.0, 1200.0)));
        let (taken, _) = live.take().expect("drag moved scroll");
        assert_eq!(taken.scroll, (0.0, 1200.0));
        assert_eq!(taken.pending, (0.0, 0.0));
        assert_eq!(taken.fling, (0.0, 0.0));
    }
}
