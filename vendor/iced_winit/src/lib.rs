//! A windowing shell for Iced, on top of [`winit`].
//!
//! ![The native path of the Iced ecosystem](https://github.com/iced-rs/iced/blob/0525d76ff94e828b7b21634fa94a747022001c83/docs/graphs/native.png?raw=true)
//!
//! `iced_winit` offers some convenient abstractions on top of [`iced_runtime`]
//! to quickstart development when using [`winit`].
//!
//! It exposes a renderer-agnostic [`Program`] trait that can be implemented
//! and then run with a simple call. The use of this trait is optional.
//!
//! Additionally, a [`conversion`] module is available for users that decide to
//! implement a custom event loop.
//!
//! [`iced_runtime`]: https://github.com/iced-rs/iced/tree/0.14/runtime
//! [`winit`]: https://github.com/rust-windowing/winit
//! [`conversion`]: crate::conversion
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/iced-rs/iced/9ab6923e943f784985e9ef9ca28b10278297225d/docs/logo.svg"
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
pub use iced_debug as debug;
pub use iced_program as program;
pub use program::core;
pub use program::graphics;
pub use program::runtime;
pub use runtime::futures;
pub use winit;

pub mod clipboard;
pub mod conversion;

mod error;
mod proxy;
mod window;

/// A ceiling on how often the window is redrawn (Libertum patch, see docs/decisions.md).
///
/// A redraw requested sooner than the ceiling allows is put off until it is due, and whatever
/// arrived meanwhile is drawn together in that one frame, so a cap saves graphics work without
/// dropping input. The ceiling can only lower the rate: with vsync the display's refresh rate
/// still applies.
pub mod frame_cap {
    use crate::core::time::{Duration, Instant};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Frames per second; 0 means no ceiling.
    static MAX_FPS: AtomicU32 = AtomicU32::new(0);
    /// Set while the window is not in front: redraws are held to one a second (Libertum patch).
    static BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Puts the window on, or takes it off, the one-frame-a-second idle rate.
    pub fn set_background(background: bool) {
        BACKGROUND.store(background, Ordering::Relaxed);
    }

    /// When the wheel, a button or a finger was last used over the window.
    static USED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    /// How long after that a window not in front still draws at its usual rate: a flick of the
    /// touchpad glides on for a while.
    const IN_USE_FOR: Duration = Duration::from_secs(3);

    /// Notes that the wheel, a button or a finger is being used over the window.
    pub(crate) fn note_use() {
        if BACKGROUND.load(Ordering::Relaxed) {
            *USED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
    }

    /// Whether the window idles: not in front, and not being scrolled where it is.
    fn is_idle() -> bool {
        BACKGROUND.load(Ordering::Relaxed)
            && USED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none_or(|used| used.elapsed() > IN_USE_FOR)
    }

    /// The display's refresh rate in millihertz, 0 when unknown (Libertum patch).
    static DISPLAY_MILLIHERTZ: AtomicU32 = AtomicU32::new(0);

    /// Records the display's refresh rate in millihertz (`None` if the platform does not say).
    pub fn set_display_millihertz(millihertz: Option<u32>) {
        DISPLAY_MILLIHERTZ.store(millihertz.unwrap_or(0), Ordering::Relaxed);
    }

    /// The display's refresh rate in frames per second, if the platform reported one.
    pub fn display_fps() -> Option<f32> {
        match DISPLAY_MILLIHERTZ.load(Ordering::Relaxed) {
            0 => None,
            mhz => Some(mhz as f32 / 1000.0),
        }
    }

    /// Sets the ceiling, or removes it with `None`. Takes effect from the next redraw.
    pub fn set_max_fps(fps: Option<u32>) {
        MAX_FPS.store(fps.unwrap_or(0), Ordering::Relaxed);
    }

    /// Number of top-level `update` calls in the current batch that reported no visible change.
    static SKIPPED_UPDATES: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    /// Whether an `update` in the current batch asked for its frame to be held back.
    static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// The longest a held frame waits.
    const HOLD_FOR: Duration = Duration::from_millis(10);

    pub(crate) fn begin_update() {
        SKIPPED_UPDATES.store(0, Ordering::Relaxed);
        HOLD.store(false, Ordering::Relaxed);
    }

    /// Like [`skip_redraw`], but something did change and the rest of it follows in a moment:
    /// the frame is drawn with the next message or redraw request, or after 10 ms at the latest.
    pub fn hold_redraw() {
        HOLD.store(true, Ordering::Relaxed);
        skip_redraw();
    }

    /// How long the current batch's frame may wait, if it is held.
    pub(crate) fn hold() -> Option<Duration> {
        HOLD.load(Ordering::Relaxed).then_some(HOLD_FOR)
    }

    /// How often pointer movement is worth handling: once per frame.
    pub(crate) fn pointer_interval() -> Duration {
        const LONGEST: Duration = Duration::from_millis(15);
        min_interval().map_or(Duration::from_millis(7), |interval| interval.min(LONGEST))
    }

    /// Marks the current top-level `update` call as having changed nothing visible.
    /// `AboutToWait` skips rebuilding the UI and requesting a redraw when every message in the
    /// batch opts in and no actions were produced.
    pub fn skip_redraw() {
        let _ = SKIPPED_UPDATES.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn should_skip_redraw(batch_len: usize) -> bool {
        batch_len > 0 && SKIPPED_UPDATES.load(Ordering::Relaxed) >= batch_len
    }

    /// The time from one frame slot to the next, or `None` when nothing holds frames back.
    ///
    /// A cap within 5% of the refresh rate divided by a whole number is timed as exactly that
    /// many refreshes, so every frame stays up equally long. At the refresh rate itself vsync
    /// already paces the window, and a timer on top could only make a frame miss its refresh.
    pub fn slot_interval() -> Option<Duration> {
        if is_idle() {
            return Some(Duration::from_millis(900));
        }
        foreground_interval()
    }

    /// [`slot_interval`] of a window in front.
    pub(crate) fn foreground_interval() -> Option<Duration> {
        match MAX_FPS.load(Ordering::Relaxed) {
            0 => None,
            fps => slot_for(fps, display_fps()),
        }
    }

    /// [`slot_interval`] for a cap of `cap` on a display refreshing at `display` Hz.
    pub fn slot_for(cap: u32, display: Option<f32>) -> Option<Duration> {
        let cap = f64::from(cap.max(1));
        let Some(hz) = display.map(f64::from).filter(|hz| *hz > 1.0) else {
            return Some(Duration::from_secs_f64(1.0 / cap));
        };
        if cap >= hz * 0.95 {
            return None;
        }
        let refreshes = (hz / cap).round();
        let even = (hz / refreshes - cap).abs() <= cap * 0.05;
        Some(Duration::from_secs_f64(if even {
            refreshes / hz
        } else {
            1.0 / cap
        }))
    }

    /// The time from one refresh of the display to the next, if its rate is known.
    pub(crate) fn refresh_period() -> Option<Duration> {
        display_fps()
            .filter(|hz| *hz > 1.0)
            .map(|hz| Duration::from_secs_f64(1.0 / f64::from(hz)))
    }

    /// The shortest wait after a frame that was left out: one refresh, as vsync would have made it.
    pub(crate) fn skipped_interval() -> Duration {
        refresh_period().unwrap_or(Duration::from_micros(16_667))
    }

    /// Whether `interval` is a whole number of refreshes, and a rate for things that move.
    pub(crate) fn is_even(interval: Duration, period: Duration) -> bool {
        let refreshes = interval.as_secs_f64() / period.as_secs_f64();
        interval < Duration::from_millis(100) && (refreshes - refreshes.round()).abs() <= 0.01
    }

    /// Moves `due` to the nearest refresh of the display, given when one of them was.
    ///
    /// The window's own timer drifts against the display. Whenever the two came close, frames
    /// fell now before and now after a refresh and stayed up for one refresh or three instead of
    /// two, which looks like stutter. `due` is returned as it is when the interval is not a whole
    /// number of refreshes, or when the known refresh is too long ago to count on from.
    pub fn on_refresh(
        due: Instant,
        interval: Duration,
        refresh: Instant,
        period: Duration,
    ) -> Instant {
        const TRUSTED_FOR: Duration = Duration::from_secs(1);
        let since = due.saturating_duration_since(refresh);
        if !is_even(interval, period) || since > TRUSTED_FOR {
            return due;
        }
        refresh + period.mul_f64((since.as_secs_f64() / period.as_secs_f64()).round())
    }

    /// Where in the display's refresh cycle frames are drawn (Libertum patch).
    ///
    /// A compositor picks frames up at some point of each refresh. A frame handed over close to
    /// that point is shown now one refresh earlier, now one later. Where the point lies differs
    /// between compositors and none tells, so this watches when frames are shown and moves to
    /// another quarter of the cycle when too many stay up for the wrong time.
    #[derive(Debug, Clone)]
    pub struct Phase {
        /// When the last frame was shown.
        shown: Option<Instant>,
        /// The quarter of the refresh frames are drawn at.
        quarter: usize,
        /// Frames judged at this quarter, and how many of them were uneven.
        judged: u32,
        uneven: u32,
        /// The share of uneven frames each quarter had, once tried.
        tried: [Option<f32>; 4],
    }

    impl Default for Phase {
        fn default() -> Self {
            Self {
                shown: None,
                quarter: 2,
                judged: 0,
                uneven: 0,
                tried: [None; 4],
            }
        }
    }

    impl Phase {
        /// How many frames are judged at a time.
        const FRAMES: u32 = 40;
        /// The share of uneven frames that is put up with. One late frame makes two uneven ones.
        const TOLERATED: f32 = 0.1;

        /// A frame was shown at `at`; frames are `interval` apart, refreshes `period`.
        pub fn shown(&mut self, at: Instant, interval: Duration, period: Duration) {
            let Some(last) = self.shown.replace(at) else {
                return;
            };
            let gap = at.saturating_duration_since(last);
            // Longer: nothing was drawn for a while, which says nothing about the pace.
            if gap > interval.mul_f64(2.5) {
                return;
            }
            self.judged += 1;
            if gap.abs_diff(interval) > period / 2 {
                self.uneven += 1;
            }
            if self.judged < Self::FRAMES {
                return;
            }

            let share = self.uneven as f32 / self.judged as f32;
            self.judged = 0;
            self.uneven = 0;
            if share <= Self::TOLERATED {
                self.tried = [None; 4];
                return;
            }
            let settled = self.tried.iter().all(Option::is_some);
            self.tried[self.quarter] = Some(share);
            if settled {
                // No quarter is good: stay with the least bad one rather than keep moving.
                return;
            }
            // The opposite point of the cycle first, then the two between.
            self.quarter = [2, 0, 3, 1]
                .into_iter()
                .find(|quarter| self.tried[*quarter].is_none())
                .unwrap_or_else(|| {
                    let share = |quarter: &usize| self.tried[*quarter].unwrap_or(1.0);
                    (0..4)
                        .min_by(|a, b| share(a).total_cmp(&share(b)))
                        .unwrap_or_default()
                });
        }

        /// The nearest moment to `due` at which frames are drawn, or `due` itself when the
        /// display's refreshes are not known.
        pub fn align(&self, due: Instant, interval: Duration, period: Duration) -> Instant {
            self.shown.map_or(due, |shown| {
                on_refresh(
                    due,
                    interval,
                    shown + period.mul_f64(self.quarter as f64 / 4.0),
                    period,
                )
            })
        }
    }

    /// How often work that follows the frame rate is worth doing, or `None` without a ceiling.
    fn min_interval() -> Option<Duration> {
        if is_idle() {
            return Some(Duration::from_millis(900));
        }
        match MAX_FPS.load(Ordering::Relaxed) {
            0 => None,
            fps => Some(Duration::from_secs_f64(0.9 / f64::from(fps))),
        }
    }
}

/// Where the pointer is, kept without a message per movement (Libertum patch).
///
/// Subscriptions do not hear of pointer movement or the wheel unless [`set_broadcast_moves`] asks
/// for it, nor of drawn frames after [`set_broadcast_frames`] turned them off, and never of key
/// releases and modifier changes: each event woke a worker thread for every subscription, for
/// nothing. Widgets still see them all, movement at most once per frame.
pub mod pointer {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    /// Two `f32`s in logical pixels, packed.
    static POSITION: AtomicU64 = AtomicU64::new(0);
    static BROADCAST: AtomicBool = AtomicBool::new(false);
    static BROADCAST_FRAMES: AtomicBool = AtomicBool::new(true);

    /// The pointer's last position in the window, in logical pixels.
    pub fn position() -> (f32, f32) {
        let packed = POSITION.load(Ordering::Relaxed);
        (
            f32::from_bits((packed >> 32) as u32),
            f32::from_bits(packed as u32),
        )
    }

    /// Records the pointer's position. The event loop does this; it is public for tests.
    pub fn set_position(x: f32, y: f32) {
        let packed = u64::from(x.to_bits()) << 32 | u64::from(y.to_bits());
        POSITION.store(packed, Ordering::Relaxed);
    }

    /// Whether subscriptions hear of each drawn frame. `window::frames` needs it.
    pub fn set_broadcast_frames(on: bool) {
        BROADCAST_FRAMES.store(on, Ordering::Relaxed);
    }

    pub(crate) fn broadcast_frames() -> bool {
        BROADCAST_FRAMES.load(Ordering::Relaxed)
    }

    /// Sends pointer movement and the wheel to subscriptions too, while something is dragged.
    pub fn set_broadcast_moves(on: bool) {
        BROADCAST.store(on, Ordering::Relaxed);
    }

    pub(crate) fn broadcast_moves() -> bool {
        BROADCAST.load(Ordering::Relaxed)
    }
}

pub use clipboard::Clipboard;
pub use error::Error;
pub use proxy::Proxy;

use crate::core::mouse;
use crate::core::renderer;
use crate::core::theme;
use crate::core::time::Instant;
use crate::core::widget::operation;
use crate::core::{Point, Size};
use crate::futures::futures::channel::mpsc;
use crate::futures::futures::channel::oneshot;
use crate::futures::futures::task;
use crate::futures::futures::{Future, StreamExt};
use crate::futures::subscription;
use crate::futures::{Executor, Runtime};
use crate::graphics::{Compositor, Shell, compositor};
use crate::runtime::image;
use crate::runtime::system;
use crate::runtime::user_interface::{self, UserInterface};
use crate::runtime::{Action, Task};

use program::Program;
use window::WindowManager;

use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::mem::ManuallyDrop;
use std::slice;
use std::sync::Arc;

/// Runs a [`Program`] with the provided settings.
pub fn run<P>(program: P) -> Result<(), Error>
where
    P: Program + 'static,
    P::Theme: theme::Base,
{
    use winit::event_loop::EventLoop;

    let boot_span = debug::boot();
    let settings = program.settings();
    let window_settings = program.window();

    let event_loop = EventLoop::with_user_event()
        .build()
        .expect("Create event loop");

    let graphics_settings = settings.clone().into();
    let display_handle = event_loop.owned_display_handle();

    let (proxy, worker) = Proxy::new(event_loop.create_proxy());

    #[cfg(feature = "debug")]
    {
        let proxy = proxy.clone();

        debug::on_hotpatch(move || {
            proxy.send_action(Action::Reload);
        });
    }

    let mut runtime = {
        let executor =
            P::Executor::new().map_err(Error::ExecutorCreationFailed)?;
        executor.spawn(worker);

        Runtime::new(executor, proxy.clone())
    };

    let (program, task) = runtime.enter(|| program::Instance::new(program));
    let is_daemon = window_settings.is_none();

    let task = if let Some(window_settings) = window_settings {
        let mut task = Some(task);

        let (_id, open) = runtime::window::open(window_settings);

        open.then(move |_| task.take().unwrap_or_else(Task::none))
    } else {
        task
    };

    if let Some(stream) = runtime::task::into_stream(task) {
        runtime.run(stream);
    }

    runtime.track(subscription::into_recipes(
        runtime.enter(|| program.subscription().map(Action::Output)),
    ));

    let (event_sender, event_receiver) = mpsc::unbounded();
    let (control_sender, control_receiver) = mpsc::unbounded();
    let (system_theme_sender, system_theme_receiver) = oneshot::channel();

    let instance = Box::pin(run_instance::<P>(
        program,
        runtime,
        proxy.clone(),
        event_receiver,
        control_sender,
        display_handle,
        is_daemon,
        graphics_settings,
        settings.fonts,
        system_theme_receiver,
    ));

    let context = task::Context::from_waker(task::noop_waker_ref());

    struct Runner<Message: 'static, F> {
        instance: std::pin::Pin<Box<F>>,
        context: task::Context<'static>,
        id: Option<String>,
        sender: mpsc::UnboundedSender<Event<Action<Message>>>,
        receiver: mpsc::UnboundedReceiver<Control>,
        error: Option<Error>,
        system_theme: Option<oneshot::Sender<theme::Mode>>,

        #[cfg(target_arch = "wasm32")]
        canvas: Option<web_sys::HtmlCanvasElement>,
    }

    let runner = Runner {
        instance,
        context,
        id: settings.id,
        sender: event_sender,
        receiver: control_receiver,
        error: None,
        system_theme: Some(system_theme_sender),

        #[cfg(target_arch = "wasm32")]
        canvas: None,
    };

    boot_span.finish();

    impl<Message, F> winit::application::ApplicationHandler<Action<Message>>
        for Runner<Message, F>
    where
        F: Future<Output = ()>,
    {
        fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            if let Some(sender) = self.system_theme.take() {
                let _ = sender.send(
                    event_loop
                        .system_theme()
                        .map(conversion::theme_mode)
                        .unwrap_or_default(),
                );
            }
        }

        fn new_events(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            cause: winit::event::StartCause,
        ) {
            self.process_event(
                event_loop,
                Event::EventLoopAwakened(winit::event::Event::NewEvents(cause)),
            );
        }

        fn window_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            window_id: winit::window::WindowId,
            event: winit::event::WindowEvent,
        ) {
            #[cfg(target_os = "windows")]
            let is_move_or_resize = matches!(
                event,
                winit::event::WindowEvent::Resized(_)
                    | winit::event::WindowEvent::Moved(_)
            );

            self.process_event(
                event_loop,
                Event::EventLoopAwakened(winit::event::Event::WindowEvent {
                    window_id,
                    event,
                }),
            );

            // TODO: Remove when unnecessary
            // On Windows, we emulate an `AboutToWait` event after every `Resized` event
            // since the event loop does not resume during resize interaction.
            // More details: https://github.com/rust-windowing/winit/issues/3272
            #[cfg(target_os = "windows")]
            {
                if is_move_or_resize {
                    self.process_event(
                        event_loop,
                        Event::EventLoopAwakened(
                            winit::event::Event::AboutToWait,
                        ),
                    );
                }
            }
        }

        fn user_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            action: Action<Message>,
        ) {
            self.process_event(
                event_loop,
                Event::EventLoopAwakened(winit::event::Event::UserEvent(
                    action,
                )),
            );
        }

        fn about_to_wait(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
        ) {
            self.process_event(
                event_loop,
                Event::EventLoopAwakened(winit::event::Event::AboutToWait),
            );
        }
    }

    impl<Message, F> Runner<Message, F>
    where
        F: Future<Output = ()>,
    {
        fn process_event(
            &mut self,
            event_loop: &winit::event_loop::ActiveEventLoop,
            event: Event<Action<Message>>,
        ) {
            if event_loop.exiting() {
                return;
            }

            self.sender.start_send(event).expect("Send event");

            loop {
                let poll = self.instance.as_mut().poll(&mut self.context);

                match poll {
                    task::Poll::Pending => match self.receiver.try_recv() {
                        Ok(control) => match control {
                            Control::ChangeFlow(flow) => {
                                use winit::event_loop::ControlFlow;

                                match (event_loop.control_flow(), flow) {
                                    (
                                        ControlFlow::WaitUntil(current),
                                        ControlFlow::WaitUntil(new),
                                    ) if current > Instant::now()
                                        && current < new => {}
                                    (
                                        ControlFlow::WaitUntil(current),
                                        ControlFlow::Wait,
                                    ) if current > Instant::now() => {}
                                    _ => {
                                        event_loop.set_control_flow(flow);
                                    }
                                }
                            }
                            Control::CreateWindow {
                                id,
                                settings,
                                title,
                                scale_factor,
                                monitor,
                                on_open,
                            } => {
                                let exit_on_close_request =
                                    settings.exit_on_close_request;

                                let visible = settings.visible;

                                #[cfg(target_arch = "wasm32")]
                                let target =
                                    settings.platform_specific.target.clone();

                                let window_attributes =
                                    conversion::window_attributes(
                                        settings,
                                        &title,
                                        scale_factor,
                                        monitor
                                            .or(event_loop.primary_monitor()),
                                        self.id.clone(),
                                    )
                                    .with_visible(false);

                                #[cfg(target_arch = "wasm32")]
                                let window_attributes = {
                                    use winit::platform::web::WindowAttributesExtWebSys;
                                    window_attributes
                                        .with_canvas(self.canvas.take())
                                };

                                log::info!(
                                    "Window attributes for id `{id:#?}`: {window_attributes:#?}"
                                );

                                // On macOS, the `position` in `WindowAttributes` represents the "inner"
                                // position of the window; while on other platforms it's the "outer" position.
                                // We fix the inconsistency on macOS by positioning the window after creation.
                                #[cfg(target_os = "macos")]
                                let mut window_attributes = window_attributes;

                                #[cfg(target_os = "macos")]
                                let position =
                                    window_attributes.position.take();

                                let window = event_loop
                                    .create_window(window_attributes)
                                    .expect("Create window");

                                #[cfg(target_os = "macos")]
                                if let Some(position) = position {
                                    window.set_outer_position(position);
                                }

                                #[cfg(target_arch = "wasm32")]
                                {
                                    use winit::platform::web::WindowExtWebSys;

                                    let canvas = window
                                        .canvas()
                                        .expect("Get window canvas");

                                    let _ = canvas.set_attribute(
                                        "style",
                                        "display: block; width: 100%; height: 100%",
                                    );

                                    let window = web_sys::window().unwrap();
                                    let document = window.document().unwrap();
                                    let body = document.body().unwrap();

                                    let target = target.and_then(|target| {
                                        body.query_selector(&format!(
                                            "#{target}"
                                        ))
                                        .ok()
                                        .unwrap_or(None)
                                    });

                                    match target {
                                        Some(node) => {
                                            let _ = node
                                                .replace_with_with_node_1(
                                                    &canvas,
                                                )
                                                .expect(&format!(
                                                    "Could not replace #{}",
                                                    node.id()
                                                ));
                                        }
                                        None => {
                                            let _ = body
                                                .append_child(&canvas)
                                                .expect(
                                                "Append canvas to HTML body",
                                            );
                                        }
                                    };
                                }

                                self.process_event(
                                    event_loop,
                                    Event::WindowCreated {
                                        id,
                                        window: Arc::new(window),
                                        exit_on_close_request,
                                        make_visible: visible,
                                        on_open,
                                    },
                                );
                            }
                            Control::Exit => {
                                self.process_event(event_loop, Event::Exit);
                                event_loop.exit();
                                break;
                            }
                            Control::Crash(error) => {
                                self.error = Some(error);
                                event_loop.exit();
                            }
                            Control::SetAutomaticWindowTabbing(_enabled) => {
                                #[cfg(target_os = "macos")]
                                {
                                    use winit::platform::macos::ActiveEventLoopExtMacOS;
                                    event_loop
                                        .set_allows_automatic_window_tabbing(
                                            _enabled,
                                        );
                                }
                            }
                        },
                        _ => {
                            break;
                        }
                    },
                    task::Poll::Ready(_) => {
                        event_loop.exit();
                        break;
                    }
                };
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut runner = runner;
        let _ = event_loop.run_app(&mut runner);

        runner.error.map(Err).unwrap_or(Ok(()))
    }

    #[cfg(target_arch = "wasm32")]
    {
        use winit::platform::web::EventLoopExtWebSys;
        let _ = event_loop.spawn_app(runner);

        Ok(())
    }
}

#[derive(Debug)]
enum Event<Message: 'static> {
    WindowCreated {
        id: window::Id,
        window: Arc<winit::window::Window>,
        exit_on_close_request: bool,
        make_visible: bool,
        on_open: oneshot::Sender<window::Id>,
    },
    EventLoopAwakened(winit::event::Event<Message>),
    Exit,
}

#[derive(Debug)]
enum Control {
    ChangeFlow(winit::event_loop::ControlFlow),
    Exit,
    Crash(Error),
    CreateWindow {
        id: window::Id,
        settings: window::Settings,
        title: String,
        monitor: Option<winit::monitor::MonitorHandle>,
        on_open: oneshot::Sender<window::Id>,
        scale_factor: f32,
    },
    SetAutomaticWindowTabbing(bool),
}

async fn run_instance<P>(
    mut program: program::Instance<P>,
    mut runtime: Runtime<P::Executor, Proxy<P::Message>, Action<P::Message>>,
    mut proxy: Proxy<P::Message>,
    mut event_receiver: mpsc::UnboundedReceiver<Event<Action<P::Message>>>,
    mut control_sender: mpsc::UnboundedSender<Control>,
    display_handle: winit::event_loop::OwnedDisplayHandle,
    is_daemon: bool,
    graphics_settings: graphics::Settings,
    default_fonts: Vec<Cow<'static, [u8]>>,
    mut _system_theme: oneshot::Receiver<theme::Mode>,
) where
    P: Program + 'static,
    P::Theme: theme::Base,
{
    use winit::event;
    use winit::event_loop::ControlFlow;

    let mut window_manager = WindowManager::new();
    let mut is_window_opening = !is_daemon;

    let mut compositor = None;
    let mut events = Vec::new();
    let mut messages = Vec::new();
    let mut actions = 0;

    let mut ui_caches = FxHashMap::default();
    let mut user_interfaces = ManuallyDrop::new(FxHashMap::default());
    let mut uis_need_rebuild = false;
    let mut last_pointer_move: Option<Instant> = None;
    let mut clipboard = Clipboard::unconnected();

    #[cfg(all(feature = "linux-theme-detection", target_os = "linux"))]
    let mut system_theme = {
        let to_mode = |color_scheme| match color_scheme {
            mundy::ColorScheme::NoPreference => theme::Mode::None,
            mundy::ColorScheme::Light => theme::Mode::Light,
            mundy::ColorScheme::Dark => theme::Mode::Dark,
        };

        runtime.run(
            mundy::Preferences::stream(mundy::Interest::ColorScheme)
                .map(move |preferences| {
                    Action::System(system::Action::NotifyTheme(to_mode(
                        preferences.color_scheme,
                    )))
                })
                .boxed(),
        );

        runtime
            .enter(|| {
                mundy::Preferences::once_blocking(
                    mundy::Interest::ColorScheme,
                    core::time::Duration::from_millis(200),
                )
            })
            .map(|preferences| to_mode(preferences.color_scheme))
            .unwrap_or_default()
    };

    #[cfg(not(all(feature = "linux-theme-detection", target_os = "linux")))]
    let mut system_theme =
        _system_theme.try_recv().ok().flatten().unwrap_or_default();

    log::info!("System theme: {system_theme:?}");

    'next_event: loop {
        // Empty the queue if possible
        let event = if let Ok(event) = event_receiver.try_recv() {
            Some(event)
        } else {
            event_receiver.next().await
        };

        let Some(event) = event else {
            break;
        };

        match event {
            Event::WindowCreated {
                id,
                window,
                exit_on_close_request,
                make_visible,
                on_open,
            } => {
                if compositor.is_none() {
                    let (compositor_sender, compositor_receiver) =
                        oneshot::channel();

                    let create_compositor = {
                        let window = window.clone();
                        let display_handle = display_handle.clone();
                        let proxy = proxy.clone();
                        let default_fonts = default_fonts.clone();

                        async move {
                            let shell = Shell::new(proxy.clone());

                            let mut compositor =
                                <P::Renderer as compositor::Default>::Compositor::new(
                                    graphics_settings,
                                    display_handle,
                                    window,
                                    shell,
                                ).await;

                            if let Ok(compositor) = &mut compositor {
                                for font in default_fonts {
                                    compositor.load_font(font.clone());
                                }
                            }

                            compositor_sender
                                .send(compositor)
                                .ok()
                                .expect("Send compositor");

                            // HACK! Send a proxy event on completion to trigger
                            // a runtime re-poll
                            // TODO: Send compositor through proxy (?)
                            {
                                let (sender, _receiver) = oneshot::channel();

                                proxy.send_action(Action::Window(
                                    runtime::window::Action::GetLatest(sender),
                                ));
                            }
                        }
                    };

                    #[cfg(target_arch = "wasm32")]
                    wasm_bindgen_futures::spawn_local(create_compositor);

                    #[cfg(not(target_arch = "wasm32"))]
                    runtime.block_on(create_compositor);

                    match compositor_receiver
                        .await
                        .expect("Wait for compositor")
                    {
                        Ok(new_compositor) => {
                            compositor = Some(new_compositor);
                        }
                        Err(error) => {
                            let _ = control_sender
                                .start_send(Control::Crash(error.into()));
                            continue;
                        }
                    }
                }

                let window_theme = window
                    .theme()
                    .map(conversion::theme_mode)
                    .unwrap_or_default();

                if system_theme != window_theme {
                    system_theme = window_theme;

                    runtime.broadcast(subscription::Event::SystemThemeChanged(
                        window_theme,
                    ));
                }

                let is_first = window_manager.is_empty();
                let mut window = window_manager.insert(
                    id,
                    window,
                    &program,
                    compositor
                        .as_mut()
                        .expect("Compositor must be initialized"),
                    exit_on_close_request,
                    system_theme,
                );

                window.raw.set_theme(conversion::window_theme(
                    window.state.theme_mode(),
                ));

                debug::theme_changed(|| {
                    if is_first {
                        theme::Base::palette(window.state.theme())
                    } else {
                        None
                    }
                });

                let logical_size = window.state.logical_size();

                if uis_need_rebuild {
                    user_interfaces = ManuallyDrop::new(build_user_interfaces(
                        &program,
                        &mut window_manager,
                        std::mem::take(&mut ui_caches),
                    ));
                    uis_need_rebuild = false;
                    window = window_manager.get_mut(id).unwrap();
                }

                let _ = user_interfaces.insert(
                    id,
                    build_user_interface(
                        &program,
                        user_interface::Cache::default(),
                        &mut window.renderer,
                        logical_size,
                        id,
                    ),
                );
                let _ = ui_caches.insert(id, user_interface::Cache::default());

                if make_visible {
                    window.raw.set_visible(true);
                }

                events.push((
                    id,
                    core::Event::Window(window::Event::Opened {
                        position: window.position(),
                        size: window.logical_size(),
                    }),
                ));

                if clipboard.window_id().is_none() {
                    clipboard = Clipboard::connect(window.raw.clone());
                }

                let _ = on_open.send(id);
                is_window_opening = false;
            }
            Event::EventLoopAwakened(event) => {
                match event {
                    event::Event::NewEvents(event::StartCause::Init) => {
                        for (_id, window) in window_manager.iter_mut() {
                            window.raw.request_redraw();
                        }
                    }
                    event::Event::NewEvents(
                        event::StartCause::ResumeTimeReached { .. },
                    ) => {
                        let now = Instant::now();

                        for (_id, window) in window_manager.iter_mut() {
                            if let Some(redraw_at) = window.redraw_at
                                && redraw_at <= now
                            {
                                window.raw.request_redraw();
                                window.redraw_at = None;
                            }
                        }

                        if let Some(redraw_at) = window_manager.redraw_at() {
                            let _ =
                                control_sender.start_send(Control::ChangeFlow(
                                    ControlFlow::WaitUntil(redraw_at),
                                ));
                        } else {
                            let _ = control_sender.start_send(
                                Control::ChangeFlow(ControlFlow::Wait),
                            );
                        }
                    }
                    event::Event::UserEvent(action) => {
                        if uis_need_rebuild && needs_interfaces(&action) {
                            user_interfaces =
                                ManuallyDrop::new(build_user_interfaces(
                                    &program,
                                    &mut window_manager,
                                    std::mem::take(&mut ui_caches),
                                ));
                            uis_need_rebuild = false;
                        }
                        run_action(
                            action,
                            &program,
                            &mut runtime,
                            &mut compositor,
                            &mut events,
                            &mut messages,
                            &mut clipboard,
                            &mut control_sender,
                            &mut user_interfaces,
                            &mut window_manager,
                            &mut ui_caches,
                            &mut is_window_opening,
                            &mut system_theme,
                        );
                        actions += 1;
                    }
                    event::Event::WindowEvent {
                        window_id: id,
                        event: event::WindowEvent::RedrawRequested,
                        ..
                    } => {
                        let Some(mut current_compositor) = compositor.as_mut()
                        else {
                            continue;
                        };

                        let Some((id, mut window)) =
                            window_manager.get_mut_alias(id)
                        else {
                            continue;
                        };

                        let physical_size = window.state.physical_size();
                        let mut logical_size = window.state.logical_size();

                        if physical_size.width == 0
                            || physical_size.height == 0
                            || window.occluded
                        {
                            window.redraw_at = None;
                            continue;
                        }

                        // Frame cap: too soon after the last frame, so wait until it is due.
                        // A resize is never held back.
                        if window.surface_version == window.state.surface_version()
                            && let Some(interval) = frame_cap::slot_interval().or_else(|| {
                                window.frame_skipped.then(frame_cap::skipped_interval)
                            })
                        {
                            // Slots follow one another, not the end of the last present: that
                            // added each frame's own render time to the wait, which cost slow
                            // machines the most and left frames out of step with the display.
                            const EARLY: core::time::Duration =
                                core::time::Duration::from_micros(500);
                            let now = Instant::now();
                            let period = frame_cap::refresh_period();
                            // Slower than the display, not just waiting after a skipped frame.
                            let is_slower =
                                period.is_some_and(|period| interval > period.mul_f64(1.5));
                            if let Some(period) = period.filter(|_| is_slower) {
                                for at in window.raw.take_presented() {
                                    window.phase.shown(at, interval, period);
                                }
                            }
                            let due = window.frame_slot.map(|slot| {
                                let due = slot + interval;
                                period.map_or(due, |period| {
                                    window.phase.align(due, interval, period)
                                })
                            });
                            if let Some(due) = due
                                && now + EARLY < due
                            {
                                window.redraw_at = Some(due);
                                // A compositor with nothing to show for one refresh goes to sleep
                                // and shows the next frame a refresh late now and then. Seen on a
                                // 120 Hz screen: 5 to 20% of the frames at 60 fps, under 1% with
                                // this commit in between.
                                if !window.kept_awake
                                    && is_slower
                                    && period.is_some_and(|period| {
                                        frame_cap::is_even(interval, period)
                                    })
                                {
                                    window.kept_awake = true;
                                    window.raw.commit_without_frame();
                                }
                                let _ = control_sender.start_send(
                                    Control::ChangeFlow(ControlFlow::WaitUntil(due)),
                                );
                                continue;
                            }
                            window.kept_awake = false;
                            // Well past the slot (the window was still): start again from now.
                            window.frame_slot = Some(
                                due.filter(|due| {
                                    now.saturating_duration_since(*due) <= interval / 2
                                })
                                .unwrap_or(now),
                            );
                        } else {
                            window.frame_slot = None;
                        }

                        // This frame covers whatever was waiting; widgets ask again below.
                        window.redraw_at = None;

                        // Ensure user interfaces exist before redrawing (a prior no-op update
                        // may have deferred rebuilding them).
                        if uis_need_rebuild {
                            user_interfaces =
                                ManuallyDrop::new(build_user_interfaces(
                                    &program,
                                    &mut window_manager,
                                    std::mem::take(&mut ui_caches),
                                ));
                            uis_need_rebuild = false;
                            // Re-fetch `window` after borrowing `window_manager` mutably.
                            window = window_manager.get_mut(id).unwrap();
                        }

                        // Window was resized between redraws
                        if window.surface_version
                            != window.state.surface_version()
                        {
                            let ui = user_interfaces
                                .remove(&id)
                                .expect("Remove user interface");

                            let layout_span = debug::layout(id);
                            let _ = user_interfaces.insert(
                                id,
                                ui.relayout(logical_size, &mut window.renderer),
                            );
                            layout_span.finish();

                            current_compositor.configure_surface(
                                &mut window.surface,
                                physical_size.width,
                                physical_size.height,
                            );

                            window.surface_version =
                                window.state.surface_version();
                        }

                        // Animations advance by the slot, not by when the timer happened to wake
                        // the window, so that every frame moves things equally far.
                        let redraw_event = core::Event::Window(
                            window::Event::RedrawRequested(
                                window.frame_slot.unwrap_or_else(Instant::now),
                            ),
                        );

                        let cursor = window.state.cursor();

                        let mut interface = user_interfaces
                            .get_mut(&id)
                            .expect("Get user interface");

                        let interact_span = debug::interact(id);
                        let mut redraw_count = 0;

                        let state = loop {
                            let message_count = messages.len();
                            let (state, _) = interface.update(
                                slice::from_ref(&redraw_event),
                                cursor,
                                &mut window.renderer,
                                &mut clipboard,
                                &mut messages,
                            );

                            if message_count == messages.len()
                                && !state.has_layout_changed()
                            {
                                break state;
                            }

                            if redraw_count >= 2 {
                                log::warn!(
                                    "More than 3 consecutive RedrawRequested events \
                                    produced layout invalidation"
                                );

                                break state;
                            }

                            redraw_count += 1;

                            if !messages.is_empty() {
                                let caches: FxHashMap<_, _> =
                                    ManuallyDrop::into_inner(user_interfaces)
                                        .into_iter()
                                        .map(|(id, interface)| {
                                            (id, interface.into_cache())
                                        })
                                        .collect();

                                let actions = update(
                                    &mut program,
                                    &mut runtime,
                                    &mut messages,
                                );

                                user_interfaces =
                                    ManuallyDrop::new(build_user_interfaces(
                                        &program,
                                        &mut window_manager,
                                        caches,
                                    ));

                                for action in actions {
                                    // Defer all window actions to avoid compositor
                                    // race conditions while redrawing
                                    if let Action::Window(_) = action {
                                        proxy.send_action(action);
                                        continue;
                                    }

                                    run_action(
                                        action,
                                        &program,
                                        &mut runtime,
                                        &mut compositor,
                                        &mut events,
                                        &mut messages,
                                        &mut clipboard,
                                        &mut control_sender,
                                        &mut user_interfaces,
                                        &mut window_manager,
                                        &mut ui_caches,
                                        &mut is_window_opening,
                                        &mut system_theme,
                                    );
                                }

                                for (window_id, window) in
                                    window_manager.iter_mut()
                                {
                                    // We are already redrawing this window
                                    if window_id == id {
                                        continue;
                                    }

                                    window.raw.request_redraw();
                                }

                                let Some(next_compositor) = compositor.as_mut()
                                else {
                                    continue 'next_event;
                                };

                                current_compositor = next_compositor;
                                window = window_manager.get_mut(id).unwrap();

                                // Window scale factor changed during a redraw request
                                if logical_size != window.state.logical_size() {
                                    logical_size = window.state.logical_size();

                                    log::debug!(
                                        "Window scale factor changed during a redraw request"
                                    );

                                    let ui = user_interfaces
                                        .remove(&id)
                                        .expect("Remove user interface");

                                    let layout_span = debug::layout(id);
                                    let _ = user_interfaces.insert(
                                        id,
                                        ui.relayout(
                                            logical_size,
                                            &mut window.renderer,
                                        ),
                                    );
                                    layout_span.finish();
                                }

                                interface =
                                    user_interfaces.get_mut(&id).unwrap();
                            }
                        };
                        interact_span.finish();

                        let draw_span = debug::draw(id);
                        interface.draw(
                            &mut window.renderer,
                            window.state.theme(),
                            &renderer::Style {
                                text_color: window.state.text_color(),
                            },
                            cursor,
                        );
                        draw_span.finish();

                        if let user_interface::State::Updated {
                            redraw_request,
                            input_method,
                            mouse_interaction,
                            ..
                        } = state
                        {
                            window.request_redraw(redraw_request);
                            window.request_input_method(input_method);
                            window.update_mouse(mouse_interaction);
                        }

                        if pointer::broadcast_frames() {
                            runtime.broadcast(subscription::Event::Interaction {
                                window: id,
                                event: redraw_event,
                                status: core::event::Status::Ignored,
                            });
                        }

                        window.draw_preedit();

                        core::window::set_paced_by_display(
                            frame_cap::foreground_interval().is_none(),
                        );
                        let present_span = debug::present(id);
                        // Our iced_wgpu leaves out frames that change nothing.
                        let mut presented = false;
                        match current_compositor.present(
                            &mut window.renderer,
                            &mut window.surface,
                            window.state.viewport(),
                            window.state.background_color(),
                            || {
                                presented = true;
                                if window.frame_slot.is_some() {
                                    window.raw.request_presented();
                                }
                                window.raw.pre_present_notify();
                            },
                        ) {
                            Ok(()) => {
                                present_span.finish();
                                window.frame_skipped = !presented;
                                if !presented {
                                    // The next frame has to wait for the refresh this one did
                                    // not wait for.
                                    let _ = window.frame_slot.get_or_insert_with(Instant::now);
                                    window.raw.commit_without_frame();
                                }
                                let now = Instant::now();
                                // The refresh rate is asked for about once a second: reading
                                // the monitor on every frame would be wasted work.
                                // Timed on its own clock: measured from the last present it was
                                // only asked after a still second, so a rate that was unknown
                                // for the first frame (Wayland has not placed the window yet)
                                // stayed unknown for as long as the window kept drawing.
                                if window
                                    .display_checked
                                    .is_none_or(|last| now.duration_since(last).as_millis() > 1000)
                                {
                                    window.display_checked = Some(now);
                                    frame_cap::set_display_millihertz(
                                        window
                                            .raw
                                            .current_monitor()
                                            .and_then(|m| m.refresh_rate_millihertz()),
                                    );
                                }
                                window.last_present = Some(now);
                            }
                            Err(error) => match error {
                                compositor::SurfaceError::OutOfMemory => {
                                    // This is an unrecoverable error.
                                    panic!("{error:?}");
                                }
                                compositor::SurfaceError::Outdated
                                | compositor::SurfaceError::Lost => {
                                    present_span.finish();

                                    // Reconfigure surface and try redrawing
                                    let physical_size =
                                        window.state.physical_size();

                                    if error == compositor::SurfaceError::Lost {
                                        window.surface = current_compositor
                                            .create_surface(
                                                window.raw.clone(),
                                                physical_size.width,
                                                physical_size.height,
                                            );
                                    } else {
                                        current_compositor.configure_surface(
                                            &mut window.surface,
                                            physical_size.width,
                                            physical_size.height,
                                        );
                                    }

                                    window.raw.request_redraw();
                                }
                                _ => {
                                    present_span.finish();

                                    log::error!(
                                        "Error {error:?} when \
                                        presenting surface."
                                    );

                                    // Try rendering all windows again next frame.
                                    for (_id, window) in
                                        window_manager.iter_mut()
                                    {
                                        window.raw.request_redraw();
                                    }
                                }
                            },
                        }
                    }
                    event::Event::WindowEvent {
                        event: window_event,
                        window_id,
                    } => {
                        if !is_daemon
                            && matches!(
                                window_event,
                                winit::event::WindowEvent::Destroyed
                            )
                            && !is_window_opening
                            && window_manager.is_empty()
                        {
                            control_sender
                                .start_send(Control::Exit)
                                .expect("Send control action");

                            continue;
                        }

                        let Some((id, window)) =
                            window_manager.get_mut_alias(window_id)
                        else {
                            continue;
                        };

                        match window_event {
                            winit::event::WindowEvent::Resized(_) => {
                                window.raw.request_redraw();
                            }
                            winit::event::WindowEvent::MouseWheel { .. }
                            | winit::event::WindowEvent::MouseInput { .. }
                            | winit::event::WindowEvent::PinchGesture { .. }
                            | winit::event::WindowEvent::Touch(_) => frame_cap::note_use(),
                            winit::event::WindowEvent::ThemeChanged(theme) => {
                                let mode = conversion::theme_mode(theme);

                                if mode != system_theme {
                                    system_theme = mode;

                                    runtime.broadcast(
                                        subscription::Event::SystemThemeChanged(
                                            mode,
                                        ),
                                    );
                                }
                            }
                            _ => {}
                        }

                        if matches!(
                            window_event,
                            winit::event::WindowEvent::CloseRequested
                        ) && window.exit_on_close_request
                        {
                            run_action(
                                Action::Window(runtime::window::Action::Close(
                                    id,
                                )),
                                &program,
                                &mut runtime,
                                &mut compositor,
                                &mut events,
                                &mut messages,
                                &mut clipboard,
                                &mut control_sender,
                                &mut user_interfaces,
                                &mut window_manager,
                                &mut ui_caches,
                                &mut is_window_opening,
                                &mut system_theme,
                            );
                        } else {
                            if let event::WindowEvent::Occluded(occluded) =
                                window_event
                            {
                                let was_occluded = window.occluded;
                                window.occluded = occluded;
                                if was_occluded && !occluded {
                                    window.raw.request_redraw();
                                }
                            }

                            window.state.update(
                                &program,
                                &window.raw,
                                &window_event,
                            );

                            if let Some(event) = conversion::window_event(
                                window_event,
                                window.state.scale_factor(),
                                window.state.modifiers(),
                            ) {
                                events.push((id, event));
                            }
                        }
                    }
                    event::Event::AboutToWait => {
                        if actions > 0 {
                            proxy.free_slots(actions);
                            actions = 0;
                        }

                        if events.is_empty()
                            && messages.is_empty()
                            && window_manager.is_idle()
                        {
                            continue;
                        }

                        // Pointer movement alone is handled once per frame, with the newest
                        // position (Libertum patch). Any other event flushes it at once, in order.
                        if messages.is_empty()
                            && let Some((last_id, _)) = events.last()
                            && events.iter().all(|(id, event)| {
                                id == last_id
                                    && matches!(
                                        event,
                                        core::Event::Mouse(mouse::Event::CursorMoved { .. })
                                    )
                            })
                        {
                            drop(events.drain(..events.len() - 1));
                            let now = Instant::now();
                            let due = last_pointer_move
                                .map(|last| last + frame_cap::pointer_interval())
                                .filter(|due| now < *due);
                            if let Some(due) = due {
                                let due = window_manager
                                    .redraw_at()
                                    .map_or(due, |redraw_at| redraw_at.min(due));
                                let _ = control_sender.start_send(Control::ChangeFlow(
                                    ControlFlow::WaitUntil(due),
                                ));
                                continue;
                            }
                            last_pointer_move = Some(now);
                        }

                        let mut uis_stale = false;

                        if uis_need_rebuild && !events.is_empty() {
                            user_interfaces =
                                ManuallyDrop::new(build_user_interfaces(
                                    &program,
                                    &mut window_manager,
                                    std::mem::take(&mut ui_caches),
                                ));
                            uis_need_rebuild = false;
                        }

                        for (id, window) in window_manager.iter_mut() {
                            let interact_span = debug::interact(id);
                            let mut window_events = vec![];

                            events.retain(|(window_id, event)| {
                                if *window_id == id {
                                    window_events.push(event.clone());
                                    false
                                } else {
                                    true
                                }
                            });

                            // Messages alone give the widgets nothing to handle, and after a
                            // skipped update there is no interface to ask (Libertum patch).
                            if window_events.is_empty() {
                                continue;
                            }

                            let (ui_state, statuses) = user_interfaces
                                .get_mut(&id)
                                .expect("Get user interface")
                                .update(
                                    &window_events,
                                    window.state.cursor(),
                                    &mut window.renderer,
                                    &mut clipboard,
                                    &mut messages,
                                );

                            #[cfg(feature = "unconditional-rendering")]
                            window.request_redraw(
                                window::RedrawRequest::NextFrame,
                            );

                            match ui_state {
                                user_interface::State::Updated {
                                    redraw_request: _redraw_request,
                                    mouse_interaction,
                                    ..
                                } => {
                                    window.update_mouse(mouse_interaction);

                                    #[cfg(not(
                                        feature = "unconditional-rendering"
                                    ))]
                                    window.request_redraw(_redraw_request);
                                }
                                user_interface::State::Outdated => {
                                    uis_stale = true;
                                }
                            }

                            for (event, status) in window_events
                                .into_iter()
                                .zip(statuses.into_iter())
                            {
                                if let core::Event::Mouse(mouse::Event::CursorMoved {
                                    position,
                                }) = &event
                                {
                                    pointer::set_position(position.x, position.y);
                                }
                                if !is_broadcast(&event) {
                                    continue;
                                }
                                runtime.broadcast(
                                    subscription::Event::Interaction {
                                        window: id,
                                        event,
                                        status,
                                    },
                                );
                            }

                            interact_span.finish();
                        }

                        for (id, event) in events.drain(..) {
                            runtime.broadcast(
                                subscription::Event::Interaction {
                                    window: id,
                                    event,
                                    status: core::event::Status::Ignored,
                                },
                            );
                        }

                        if !messages.is_empty() || uis_stale {
                            let cached_interfaces: FxHashMap<_, _> =
                                if uis_need_rebuild {
                                    std::mem::take(&mut ui_caches)
                                } else {
                                    ManuallyDrop::into_inner(user_interfaces)
                                        .into_iter()
                                        .map(|(id, ui)| (id, ui.into_cache()))
                                        .collect()
                                };
                            user_interfaces =
                                ManuallyDrop::new(FxHashMap::default());

                            let batch_len = messages.len();
                            frame_cap::begin_update();
                            let actions = update(
                                &mut program,
                                &mut runtime,
                                &mut messages,
                            );

                            let skip = !uis_stale
                                && actions.is_empty()
                                && messages.is_empty()
                                && frame_cap::should_skip_redraw(batch_len);

                            if skip {
                                ui_caches = cached_interfaces;
                                uis_need_rebuild = true;

                                if let Some(wait) = frame_cap::hold() {
                                    let due = Instant::now() + wait;
                                    for (_id, window) in window_manager.iter_mut() {
                                        window.redraw_at =
                                            Some(window.redraw_at.map_or(due, |at| at.min(due)));
                                    }
                                }
                            } else {
                                user_interfaces =
                                    ManuallyDrop::new(build_user_interfaces(
                                        &program,
                                        &mut window_manager,
                                        cached_interfaces,
                                    ));
                                uis_need_rebuild = false;

                                for action in actions {
                                    run_action(
                                        action,
                                        &program,
                                        &mut runtime,
                                        &mut compositor,
                                        &mut events,
                                        &mut messages,
                                        &mut clipboard,
                                        &mut control_sender,
                                        &mut user_interfaces,
                                        &mut window_manager,
                                        &mut ui_caches,
                                        &mut is_window_opening,
                                        &mut system_theme,
                                    );
                                }

                                for (_id, window) in window_manager.iter_mut() {
                                    window.raw.request_redraw();
                                }
                            }
                        }

                        if let Some(redraw_at) = window_manager.redraw_at() {
                            let _ =
                                control_sender.start_send(Control::ChangeFlow(
                                    ControlFlow::WaitUntil(redraw_at),
                                ));
                        } else {
                            let _ = control_sender.start_send(
                                Control::ChangeFlow(ControlFlow::Wait),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Event::Exit => break,
        }
    }

    let _ = ManuallyDrop::into_inner(user_interfaces);
}

/// Whether `action` works on the interfaces, which a skipped update leaves unbuilt (Libertum patch).
///
/// A message is only queued, and handling it takes the interfaces apart again: building them for it
/// was a second view and layout of the whole window for every key typed. A redraw request builds
/// them when the frame is drawn. Public for tests.
pub fn needs_interfaces<T>(action: &Action<T>) -> bool {
    !matches!(
        action,
        Action::Output(_) | Action::Window(runtime::window::Action::RedrawAll)
    )
}

/// Whether subscriptions hear of `event`, see [`pointer`] (Libertum patch). Public for tests.
pub fn is_broadcast(event: &core::Event) -> bool {
    use core::keyboard::Event::{KeyReleased, ModifiersChanged};
    use mouse::Event::{CursorMoved, WheelScrolled};
    match event {
        core::Event::Mouse(CursorMoved { .. } | WheelScrolled { .. }) => pointer::broadcast_moves(),
        core::Event::Keyboard(KeyReleased { .. } | ModifiersChanged(_)) => false,
        _ => true,
    }
}

/// Builds a window's [`UserInterface`] for the [`Program`].
fn build_user_interface<'a, P: Program>(
    program: &'a program::Instance<P>,
    cache: user_interface::Cache,
    renderer: &mut P::Renderer,
    size: Size,
    id: window::Id,
) -> UserInterface<'a, P::Message, P::Theme, P::Renderer>
where
    P::Theme: theme::Base,
{
    let view_span = debug::view(id);
    let view = program.view(id);
    view_span.finish();

    let layout_span = debug::layout(id);
    let user_interface = UserInterface::build(view, size, cache, renderer);
    layout_span.finish();

    user_interface
}

fn update<P: Program, E: Executor>(
    program: &mut program::Instance<P>,
    runtime: &mut Runtime<E, Proxy<P::Message>, Action<P::Message>>,
    messages: &mut Vec<P::Message>,
) -> Vec<Action<P::Message>>
where
    P::Theme: theme::Base,
{
    use futures::futures;

    let mut actions = Vec::new();

    for message in messages.drain(..) {
        let task = runtime.enter(|| program.update(message));

        if let Some(mut stream) = runtime::task::into_stream(task) {
            let waker = futures::task::noop_waker_ref();
            let mut context = futures::task::Context::from_waker(waker);

            // Run immediately available actions synchronously (e.g. widget operations)
            loop {
                match runtime.enter(|| stream.poll_next_unpin(&mut context)) {
                    futures::task::Poll::Ready(Some(action)) => {
                        actions.push(action);
                    }
                    futures::task::Poll::Ready(None) => {
                        break;
                    }
                    futures::task::Poll::Pending => {
                        runtime.run(stream);
                        break;
                    }
                }
            }
        }
    }

    let subscription = runtime.enter(|| program.subscription());
    let recipes = subscription::into_recipes(subscription.map(Action::Output));

    runtime.track(recipes);

    actions
}

fn run_action<'a, P, C>(
    action: Action<P::Message>,
    program: &'a program::Instance<P>,
    runtime: &mut Runtime<P::Executor, Proxy<P::Message>, Action<P::Message>>,
    compositor: &mut Option<C>,
    events: &mut Vec<(window::Id, core::Event)>,
    messages: &mut Vec<P::Message>,
    clipboard: &mut Clipboard,
    control_sender: &mut mpsc::UnboundedSender<Control>,
    interfaces: &mut FxHashMap<
        window::Id,
        UserInterface<'a, P::Message, P::Theme, P::Renderer>,
    >,
    window_manager: &mut WindowManager<P, C>,
    ui_caches: &mut FxHashMap<window::Id, user_interface::Cache>,
    is_window_opening: &mut bool,
    system_theme: &mut theme::Mode,
) where
    P: Program,
    C: Compositor<Renderer = P::Renderer> + 'static,
    P::Theme: theme::Base,
{
    use crate::runtime::clipboard;
    use crate::runtime::window;

    match action {
        Action::Output(message) => {
            messages.push(message);
        }
        Action::Clipboard(action) => match action {
            clipboard::Action::Read { target, channel } => {
                let _ = channel.send(clipboard.read(target));
            }
            clipboard::Action::Write { target, contents } => {
                clipboard.write(target, contents);
            }
        },
        Action::Window(action) => match action {
            window::Action::Open(id, settings, channel) => {
                let monitor = window_manager.last_monitor();

                control_sender
                    .start_send(Control::CreateWindow {
                        id,
                        settings,
                        title: program.title(id),
                        scale_factor: program.scale_factor(id),
                        monitor,
                        on_open: channel,
                    })
                    .expect("Send control action");

                *is_window_opening = true;
            }
            window::Action::Close(id) => {
                let _ = ui_caches.remove(&id);
                let _ = interfaces.remove(&id);

                if let Some(window) = window_manager.remove(id) {
                    if clipboard.window_id() == Some(window.raw.id()) {
                        *clipboard = window_manager
                            .first()
                            .map(|window| window.raw.clone())
                            .map(Clipboard::connect)
                            .unwrap_or_else(Clipboard::unconnected);
                    }

                    events.push((
                        id,
                        core::Event::Window(core::window::Event::Closed),
                    ));
                }

                if window_manager.is_empty() {
                    *compositor = None;
                }
            }
            window::Action::GetOldest(channel) => {
                let id =
                    window_manager.iter_mut().next().map(|(id, _window)| id);

                let _ = channel.send(id);
            }
            window::Action::GetLatest(channel) => {
                let id =
                    window_manager.iter_mut().last().map(|(id, _window)| id);

                let _ = channel.send(id);
            }
            window::Action::Drag(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = window.raw.drag_window();
                }
            }
            window::Action::DragResize(id, direction) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = window.raw.drag_resize_window(
                        conversion::resize_direction(direction),
                    );
                }
            }
            window::Action::Resize(id, size) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = window.raw.request_inner_size(
                        winit::dpi::LogicalSize {
                            width: size.width,
                            height: size.height,
                        }
                        .to_physical::<f32>(f64::from(
                            window.state.scale_factor(),
                        )),
                    );
                }
            }
            window::Action::SetMinSize(id, size) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_min_inner_size(size.map(|size| {
                        winit::dpi::LogicalSize {
                            width: size.width,
                            height: size.height,
                        }
                        .to_physical::<f32>(f64::from(
                            window.state.scale_factor(),
                        ))
                    }));
                }
            }
            window::Action::SetMaxSize(id, size) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_max_inner_size(size.map(|size| {
                        winit::dpi::LogicalSize {
                            width: size.width,
                            height: size.height,
                        }
                        .to_physical::<f32>(f64::from(
                            window.state.scale_factor(),
                        ))
                    }));
                }
            }
            window::Action::SetResizeIncrements(id, increments) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_resize_increments(increments.map(|size| {
                        winit::dpi::LogicalSize {
                            width: size.width,
                            height: size.height,
                        }
                        .to_physical::<f32>(f64::from(
                            window.state.scale_factor(),
                        ))
                    }));
                }
            }
            window::Action::SetResizable(id, resizable) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_resizable(resizable);
                }
            }
            window::Action::GetSize(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let size = window.logical_size();
                    let _ = channel.send(Size::new(size.width, size.height));
                }
            }
            window::Action::GetMaximized(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = channel.send(window.raw.is_maximized());
                }
            }
            window::Action::Maximize(id, maximized) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_maximized(maximized);
                }
            }
            window::Action::GetMinimized(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = channel.send(window.raw.is_minimized());
                }
            }
            window::Action::Minimize(id, minimized) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_minimized(minimized);
                }
            }
            window::Action::GetPosition(id, channel) => {
                if let Some(window) = window_manager.get(id) {
                    let position = window
                        .raw
                        .outer_position()
                        .map(|position| {
                            let position = position
                                .to_logical::<f32>(window.raw.scale_factor());

                            Point::new(position.x, position.y)
                        })
                        .ok();

                    let _ = channel.send(position);
                }
            }
            window::Action::GetScaleFactor(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let scale_factor = window.raw.scale_factor();

                    let _ = channel.send(scale_factor as f32);
                }
            }
            window::Action::Move(id, position) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_outer_position(
                        winit::dpi::LogicalPosition {
                            x: position.x,
                            y: position.y,
                        },
                    );
                }
            }
            window::Action::SetMode(id, mode) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_visible(conversion::visible(mode));
                    window.raw.set_fullscreen(conversion::fullscreen(
                        window.raw.current_monitor(),
                        mode,
                    ));
                }
            }
            window::Action::SetIcon(id, icon) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_window_icon(conversion::icon(icon));
                }
            }
            window::Action::GetMode(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let mode = if window.raw.is_visible().unwrap_or(true) {
                        conversion::mode(window.raw.fullscreen())
                    } else {
                        core::window::Mode::Hidden
                    };

                    let _ = channel.send(mode);
                }
            }
            window::Action::ToggleMaximize(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_maximized(!window.raw.is_maximized());
                }
            }
            window::Action::ToggleDecorations(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.set_decorations(!window.raw.is_decorated());
                }
            }
            window::Action::RequestUserAttention(id, attention_type) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.request_user_attention(
                        attention_type.map(conversion::user_attention),
                    );
                }
            }
            window::Action::GainFocus(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window.raw.focus_window();
                }
            }
            window::Action::SetLevel(id, level) => {
                if let Some(window) = window_manager.get_mut(id) {
                    window
                        .raw
                        .set_window_level(conversion::window_level(level));
                }
            }
            window::Action::ShowSystemMenu(id) => {
                if let Some(window) = window_manager.get_mut(id)
                    && let mouse::Cursor::Available(point) =
                        window.state.cursor()
                {
                    window.raw.show_window_menu(winit::dpi::LogicalPosition {
                        x: point.x,
                        y: point.y,
                    });
                }
            }
            window::Action::GetRawId(id, channel) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = channel.send(window.raw.id().into());
                }
            }
            window::Action::Run(id, f) => {
                if let Some(window) = window_manager.get_mut(id) {
                    f(window);
                }
            }
            window::Action::Screenshot(id, channel) => {
                if let Some(window) = window_manager.get_mut(id)
                    && let Some(compositor) = compositor
                {
                    let bytes = compositor.screenshot(
                        &mut window.renderer,
                        window.state.viewport(),
                        window.state.background_color(),
                    );

                    let _ = channel.send(core::window::Screenshot::new(
                        bytes,
                        window.state.physical_size(),
                        window.state.scale_factor(),
                    ));
                }
            }
            window::Action::EnableMousePassthrough(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = window.raw.set_cursor_hittest(false);
                }
            }
            window::Action::DisableMousePassthrough(id) => {
                if let Some(window) = window_manager.get_mut(id) {
                    let _ = window.raw.set_cursor_hittest(true);
                }
            }
            window::Action::GetMonitorSize(id, channel) => {
                if let Some(window) = window_manager.get(id) {
                    let size = window.raw.current_monitor().map(|monitor| {
                        let scale = window.state.scale_factor();
                        let size = monitor.size().to_logical(f64::from(scale));

                        Size::new(size.width, size.height)
                    });

                    let _ = channel.send(size);
                }
            }
            window::Action::SetAllowAutomaticTabbing(enabled) => {
                control_sender
                    .start_send(Control::SetAutomaticWindowTabbing(enabled))
                    .expect("Send control action");
            }
            window::Action::RedrawAll => {
                for (_id, window) in window_manager.iter_mut() {
                    window.raw.request_redraw();
                }
            }
            window::Action::RelayoutAll => {
                for (id, window) in window_manager.iter_mut() {
                    if let Some(ui) = interfaces.remove(&id) {
                        let _ = interfaces.insert(
                            id,
                            ui.relayout(
                                window.state.logical_size(),
                                &mut window.renderer,
                            ),
                        );
                    }

                    window.raw.request_redraw();
                }
            }
        },
        Action::System(action) => match action {
            system::Action::GetInformation(_channel) => {
                #[cfg(feature = "sysinfo")]
                {
                    if let Some(compositor) = compositor {
                        let graphics_info = compositor.information();

                        let _ = std::thread::spawn(move || {
                            let information = system_information(graphics_info);

                            let _ = _channel.send(information);
                        });
                    }
                }
            }
            system::Action::GetTheme(channel) => {
                let _ = channel.send(*system_theme);
            }
            system::Action::NotifyTheme(mode) => {
                if mode != *system_theme {
                    *system_theme = mode;

                    runtime.broadcast(subscription::Event::SystemThemeChanged(
                        mode,
                    ));
                }

                let Some(theme) = conversion::window_theme(mode) else {
                    return;
                };

                for (_id, window) in window_manager.iter_mut() {
                    window.state.update(
                        program,
                        &window.raw,
                        &winit::event::WindowEvent::ThemeChanged(theme),
                    );
                }
            }
        },
        Action::Widget(operation) => {
            let mut current_operation = Some(operation);

            while let Some(mut operation) = current_operation.take() {
                for (id, ui) in interfaces.iter_mut() {
                    if let Some(window) = window_manager.get_mut(*id) {
                        ui.operate(&window.renderer, operation.as_mut());
                    }
                }

                match operation.finish() {
                    operation::Outcome::None => {}
                    operation::Outcome::Some(()) => {}
                    operation::Outcome::Chain(next) => {
                        current_operation = Some(next);
                    }
                }
            }
        }
        Action::Image(action) => match action {
            image::Action::Allocate(handle, sender) => {
                use core::Renderer as _;

                // TODO: Shared image cache in compositor
                if let Some((_id, window)) = window_manager.iter_mut().next() {
                    window.renderer.allocate_image(
                        &handle,
                        move |allocation| {
                            let _ = sender.send(allocation);
                        },
                    );
                }
            }
        },
        Action::LoadFont { bytes, channel } => {
            if let Some(compositor) = compositor {
                // TODO: Error handling (?)
                compositor.load_font(bytes.clone());

                let _ = channel.send(Ok(()));
            }
        }
        Action::Reload => {
            for (id, window) in window_manager.iter_mut() {
                let Some(ui) = interfaces.remove(&id) else {
                    continue;
                };

                let cache = ui.into_cache();
                let size = window.logical_size();

                let _ = interfaces.insert(
                    id,
                    build_user_interface(
                        program,
                        cache,
                        &mut window.renderer,
                        size,
                        id,
                    ),
                );

                window.raw.request_redraw();
            }
        }
        Action::Exit => {
            control_sender
                .start_send(Control::Exit)
                .expect("Send control action");
        }
    }
}

/// Build the user interface for every window.
pub fn build_user_interfaces<'a, P: Program, C>(
    program: &'a program::Instance<P>,
    window_manager: &mut WindowManager<P, C>,
    mut cached_user_interfaces: FxHashMap<window::Id, user_interface::Cache>,
) -> FxHashMap<window::Id, UserInterface<'a, P::Message, P::Theme, P::Renderer>>
where
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    for (id, window) in window_manager.iter_mut() {
        window.state.synchronize(program, id, &window.raw);
    }

    debug::theme_changed(|| {
        window_manager
            .first()
            .and_then(|window| theme::Base::palette(window.state.theme()))
    });

    cached_user_interfaces
        .drain()
        .filter_map(|(id, cache)| {
            let window = window_manager.get_mut(id)?;

            Some((
                id,
                build_user_interface(
                    program,
                    cache,
                    &mut window.renderer,
                    window.state.logical_size(),
                    id,
                ),
            ))
        })
        .collect()
}

/// Returns true if the provided event should cause a [`Program`] to
/// exit.
pub fn user_force_quit(
    event: &winit::event::WindowEvent,
    _modifiers: winit::keyboard::ModifiersState,
) -> bool {
    match event {
        #[cfg(target_os = "macos")]
        winit::event::WindowEvent::KeyboardInput {
            event:
                winit::event::KeyEvent {
                    logical_key: winit::keyboard::Key::Character(c),
                    state: winit::event::ElementState::Pressed,
                    ..
                },
            ..
        } if c == "q" && _modifiers.super_key() => true,
        _ => false,
    }
}

#[cfg(feature = "sysinfo")]
fn system_information(
    graphics: compositor::Information,
) -> system::Information {
    use sysinfo::{Process, System};

    let mut system = System::new_all();
    system.refresh_all();

    let cpu_brand = system
        .cpus()
        .first()
        .map(|cpu| cpu.brand().to_string())
        .unwrap_or_default();

    let memory_used = sysinfo::get_current_pid()
        .and_then(|pid| system.process(pid).ok_or("Process not found"))
        .map(Process::memory)
        .ok();

    system::Information {
        system_name: System::name(),
        system_kernel: System::kernel_version(),
        system_version: System::long_os_version(),
        system_short_version: System::os_version(),
        cpu_brand,
        cpu_cores: system.physical_core_count(),
        memory_total: system.total_memory(),
        memory_used,
        graphics_adapter: graphics.adapter,
        graphics_backend: graphics.backend,
    }
}
