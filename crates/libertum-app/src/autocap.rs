//! The **Auto** frame rate limit: starts near 60 fps and climbs to the highest rate the display and
//! the machine hold.
//!
//! Every step is the refresh rate divided by a whole number, so each frame stays up equally long:
//! the lowest that is 60 or more (72 on a 144 Hz screen, 75 on 75 Hz), half the rate, and the rate
//! itself. A 60 Hz screen has only 60. The step reached is saved and tried first next time.
//! Each window of scrolling is judged against what the current step delivers on this display
//! ([`deliverable_fps`]). A step up is
//! tried after [`UP_AFTER`] windows in a row within [`NEAR_LIMIT_FPS`] of that rate. A step
//! up that is not held for [`SLOW_WINDOWS`] windows in a row is undone, and the wait before the
//! next try doubles (up to [`MAX_UP_AFTER`]) until a try holds. A step that was held and later
//! falls more than 10% short for [`SLOW_WINDOWS`] windows (another program is busy) is left
//! without lengthening the wait.
//!
//! Like the sharpness governor it learns only from frames drawn while the view scrolls.

use crate::quality::deliverable_fps;

/// A rate this many frames per second or fewer below what the step delivers counts as holding it.
const NEAR_LIMIT_FPS: f32 = 2.0;
/// Windows in a row near the rate that try the next step.
const UP_AFTER: u32 = 4;
/// The longest that wait grows to after tries keep failing.
const MAX_UP_AFTER: u32 = 64;
/// Windows in a row that undo a step.
const SLOW_WINDOWS: u32 = 3;
/// Windows dropped after a change of step: the display is settling on the new rate.
const SETTLE_WINDOWS: u32 = 1;
/// The first step, in frames per second.
const BASE_FPS: u32 = 60;

/// The caps Auto climbs through on a display refreshing at `display` Hz, lowest first.
pub fn steps(display: Option<f32>) -> Vec<u32> {
    let Some(hz) = display.filter(|hz| *hz >= 1.0) else {
        return vec![BASE_FPS];
    };
    let top = hz.round() as u32;
    let mut steps = vec![top / (top / BASE_FPS).max(1)];
    for step in [top / 2, top] {
        if step > *steps.last().unwrap_or(&0) {
            steps.push(step);
        }
    }
    steps
}

#[derive(Debug, Clone)]
pub struct AutoCap {
    step: usize,
    settle: u32,
    near: u32,
    slow: u32,
    held: u32,
    up_after: u32,
    probing: bool,
    /// The rate reached in an earlier session, until the display is known.
    resume: Option<u32>,
}

impl Default for AutoCap {
    fn default() -> Self {
        Self {
            step: 0,
            settle: 0,
            near: 0,
            slow: 0,
            held: 0,
            up_after: UP_AFTER,
            probing: false,
            resume: None,
        }
    }
}

impl AutoCap {
    /// Starts from the rate an earlier session reached, if any.
    pub fn resuming(saved: Option<u32>) -> Self {
        Self {
            resume: saved,
            ..Self::default()
        }
    }

    /// The step in force: the highest one no faster than the saved rate, or the current one.
    fn index(&self, steps: &[u32]) -> usize {
        match self.resume {
            Some(fps) => steps.iter().rposition(|step| *step <= fps + 1).unwrap_or(0),
            None => self.step.min(steps.len() - 1),
        }
    }

    /// Starts again from the lowest step.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The cap in frames per second to give the window now.
    pub fn cap(&self, display: Option<f32>) -> u32 {
        let steps = steps(display);
        steps[self.index(&steps)]
    }

    /// Judges one window's frame rate. Returns true when the cap changed.
    pub fn window(&mut self, rate: f32, display: Option<f32>) -> bool {
        let steps = steps(display);
        let last = steps.len() - 1;
        if self.resume.is_some() && display.is_some() {
            self.step = self.index(&steps);
            self.resume = None;
        }
        if self.step > last {
            // The display changed to a slower one.
            self.step = last;
            self.probing = false;
            self.settle = SETTLE_WINDOWS;
            return true;
        }
        if self.settle > 0 {
            self.settle -= 1;
            return false;
        }
        let limit = deliverable_fps(steps[self.step], display);
        let near = rate >= limit - NEAR_LIMIT_FPS;
        if near {
            self.slow = 0;
            if self.probing {
                self.held += 1;
                if self.held >= UP_AFTER {
                    self.probing = false;
                    self.up_after = UP_AFTER;
                }
            }
            self.near += 1;
            if self.near >= self.up_after && self.step < last {
                self.step += 1;
                self.near = 0;
                self.held = 0;
                self.probing = true;
                self.settle = SETTLE_WINDOWS;
                return true;
            }
            return false;
        }
        self.near = 0;
        self.held = 0;
        // A tried step must hold exactly; one that has held only has to stay within 10%.
        if self.probing || rate < limit * 0.9 {
            self.slow += 1;
        } else {
            self.slow = 0;
        }
        if self.slow >= SLOW_WINDOWS && self.step > 0 {
            if self.probing {
                self.up_after = (self.up_after * 2).min(MAX_UP_AFTER);
            }
            self.step -= 1;
            self.probing = false;
            self.slow = 0;
            self.settle = SETTLE_WINDOWS;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(a: &mut AutoCap, n: u32, rate: f32, display: f32) {
        for _ in 0..n {
            a.window(rate, Some(display));
        }
    }

    #[test]
    fn the_steps_follow_the_display() {
        assert_eq!(steps(Some(144.0)), vec![72, 144]);
        assert_eq!(steps(Some(120.0)), vec![60, 120]);
        assert_eq!(steps(Some(90.0)), vec![90]);
        assert_eq!(steps(Some(240.0)), vec![60, 120, 240]);
        assert_eq!(steps(Some(165.0)), vec![82, 165]);
        assert_eq!(steps(Some(75.0)), vec![75]);
        assert_eq!(steps(Some(100.0)), vec![100]);
        assert_eq!(steps(Some(60.0)), vec![60]);
        assert_eq!(steps(Some(50.0)), vec![50]);
        assert_eq!(steps(Some(59.94)), vec![60]);
        assert_eq!(steps(None), vec![60]);
    }

    #[test]
    fn it_climbs_while_the_machine_holds_each_step() {
        let mut a = AutoCap::default();
        assert_eq!(a.cap(Some(240.0)), 60);
        feed(&mut a, UP_AFTER, 59.0, 240.0);
        assert_eq!(a.cap(Some(240.0)), 120);
        let mut a = AutoCap::default();
        assert_eq!(a.cap(Some(144.0)), 72);
        feed(&mut a, UP_AFTER, 71.0, 144.0);
        assert_eq!(a.cap(Some(144.0)), 144);
        // The top is the top.
        feed(&mut a, 40, 144.0, 144.0);
        assert_eq!(a.cap(Some(144.0)), 144);
    }

    #[test]
    fn a_120_hz_screen_goes_straight_to_120() {
        let mut a = AutoCap::default();
        feed(&mut a, UP_AFTER, 59.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
    }

    #[test]
    fn a_60_hz_screen_stays_at_60() {
        let mut a = AutoCap::default();
        feed(&mut a, 40, 60.0, 60.0);
        assert_eq!(a.cap(Some(60.0)), 60);
    }

    #[test]
    fn more_than_two_fps_short_does_not_count() {
        let mut a = AutoCap::default();
        feed(&mut a, 40, 57.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 60);
    }

    #[test]
    fn a_step_that_is_not_held_is_undone_and_the_next_try_waits_longer() {
        let mut a = AutoCap::default();
        feed(&mut a, UP_AFTER, 60.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
        feed(&mut a, SETTLE_WINDOWS + SLOW_WINDOWS, 95.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 60);
        // Four windows near the rate are no longer enough...
        feed(&mut a, SETTLE_WINDOWS + UP_AFTER, 60.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 60);
        // ...but twice as many are.
        feed(&mut a, UP_AFTER, 60.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
    }

    #[test]
    fn a_held_step_survives_a_dip_and_gives_way_to_a_long_slump() {
        let mut a = AutoCap::default();
        feed(&mut a, UP_AFTER, 60.0, 120.0);
        feed(&mut a, SETTLE_WINDOWS + UP_AFTER, 120.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
        // Within 10%: not a slump.
        feed(&mut a, 30, 112.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
        feed(&mut a, SLOW_WINDOWS - 1, 70.0, 120.0);
        feed(&mut a, 1, 120.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
        feed(&mut a, SLOW_WINDOWS, 70.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 60);
    }

    #[test]
    fn a_saved_rate_is_tried_first_and_given_up_if_it_no_longer_holds() {
        let mut a = AutoCap::resuming(Some(120));
        assert_eq!(a.cap(None), 60, "the display is not known yet");
        assert_eq!(a.cap(Some(120.0)), 120);
        assert_eq!(a.cap(Some(144.0)), 72, "never above the saved rate");
        feed(&mut a, SLOW_WINDOWS, 70.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 60);
    }

    #[test]
    fn a_slower_display_pulls_the_step_back() {
        let mut a = AutoCap::default();
        feed(&mut a, UP_AFTER, 60.0, 120.0);
        assert_eq!(a.cap(Some(120.0)), 120);
        assert!(a.window(60.0, Some(60.0)));
        assert_eq!(a.cap(Some(60.0)), 60);
    }
}
