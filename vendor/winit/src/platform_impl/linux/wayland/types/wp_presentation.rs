//! When frames really appeared on the display (Libertum patch).

use std::time::{Duration, Instant};

use sctk::reexports::client::globals::{BindError, GlobalList};
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{delegate_dispatch, Connection, Dispatch, QueueHandle};
use sctk::reexports::protocols::wp::presentation_time::client::wp_presentation::{
    Event as PresentationEvent, WpPresentation,
};
use sctk::reexports::protocols::wp::presentation_time::client::wp_presentation_feedback::{
    Event as FeedbackEvent, WpPresentationFeedback,
};

use sctk::globals::GlobalData;

use crate::platform_impl::wayland::state::WinitState;

/// The `wp_presentation` global.
#[derive(Debug)]
pub struct PresentationState {
    presentation: WpPresentation,
    /// Whether its timestamps come from the clock that `Instant` uses.
    is_monotonic: bool,
}

/// The surface a feedback object was asked for.
#[derive(Debug)]
pub struct FeedbackData {
    surface: WlSurface,
}

impl PresentationState {
    pub fn new(
        globals: &GlobalList,
        queue_handle: &QueueHandle<WinitState>,
    ) -> Result<Self, BindError> {
        let presentation = globals.bind(queue_handle, 1..=1, GlobalData)?;
        Ok(Self { presentation, is_monotonic: false })
    }

    pub fn global(&self) -> &WpPresentation {
        &self.presentation
    }
}

/// Asks when the next commit of `surface` is shown.
pub fn request_feedback(
    presentation: &WpPresentation,
    surface: &WlSurface,
    queue_handle: &QueueHandle<WinitState>,
) {
    let _ = presentation.feedback(
        surface,
        queue_handle,
        FeedbackData { surface: surface.clone() },
    );
}

impl Dispatch<WpPresentation, GlobalData, WinitState> for PresentationState {
    fn event(
        state: &mut WinitState,
        _: &WpPresentation,
        event: PresentationEvent,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        if let (PresentationEvent::ClockId { clk_id }, Some(presentation)) =
            (event, state.presentation_state.as_mut())
        {
            presentation.is_monotonic = clk_id == rustix::time::ClockId::Monotonic as u32;
        }
    }
}

impl Dispatch<WpPresentationFeedback, FeedbackData, WinitState> for PresentationState {
    fn event(
        state: &mut WinitState,
        _: &WpPresentationFeedback,
        event: FeedbackEvent,
        data: &FeedbackData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        let FeedbackEvent::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, .. } = event else {
            return;
        };
        if !state.presentation_state.as_ref().is_some_and(|state| state.is_monotonic) {
            return;
        }

        // An `Instant` cannot be made from a timestamp, only from how long ago it was.
        let shown = Duration::new((u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo), tv_nsec);
        let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let now = Duration::new(clock.tv_sec as u64, clock.tv_nsec as u32);
        // Some compositors send it just before the frame appears, so it may lie ahead.
        let at = match now.checked_sub(shown) {
            Some(ago) => Instant::now().checked_sub(ago),
            None => Instant::now().checked_add(shown - now),
        };
        let Some(at) = at else {
            return;
        };

        let window_id = crate::platform_impl::wayland::make_wid(&data.surface);
        if let Some(window) = state.windows.get_mut().get(&window_id) {
            window.lock().unwrap().frame_presented(at);
        }
    }
}

delegate_dispatch!(WinitState: [WpPresentation: GlobalData] => PresentationState);
delegate_dispatch!(WinitState: [WpPresentationFeedback: FeedbackData] => PresentationState);
