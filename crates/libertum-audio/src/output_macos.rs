//! macOS output through Audio Queue Services (AudioToolbox), declared by hand and linked as a
//! system framework, so building needs no SDK headers beyond the framework the system has.
//!
//! A queue of small buffers of 32-bit float samples. The system calls back on its own thread when
//! it has played a buffer; that hands the buffer back to a free list, and `write` waits on it,
//! which paces the clip to real time. The queue holds about a quarter of a second. A flush
//! (pause is a drop, so this is a seek) builds the queue again rather than relying on how a reset
//! returns the buffers still queued.

use super::Sink;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

type Queue = *mut c_void;
type OsStatus = i32;

/// `kAudioFormatLinearPCM`, 'lpcm'.
const LINEAR_PCM: u32 = 0x6C70_636D;
/// `kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked`; both supported Macs are little-endian.
const FLOAT_PACKED: u32 = 1 | 8;
const BUFFERS: usize = 4;
const BUFFERS_PER_SECOND: u32 = 16;

#[repr(C)]
struct StreamDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

/// `AudioQueueBuffer`.
#[repr(C)]
struct QueueBuffer {
    capacity: u32,
    data: *mut c_void,
    byte_size: u32,
    user_data: *mut c_void,
    descriptions_capacity: u32,
    descriptions: *mut c_void,
    descriptions_count: u32,
}

type Callback = unsafe extern "C" fn(*mut c_void, Queue, *mut QueueBuffer);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const StreamDescription,
        callback: Callback,
        user_data: *mut c_void,
        run_loop: *const c_void,
        run_loop_mode: *const c_void,
        flags: u32,
        out: *mut Queue,
    ) -> OsStatus;
    fn AudioQueueAllocateBuffer(queue: Queue, bytes: u32, out: *mut *mut QueueBuffer) -> OsStatus;
    fn AudioQueueEnqueueBuffer(
        queue: Queue,
        buffer: *mut QueueBuffer,
        descriptions: u32,
        descriptions_ptr: *const c_void,
    ) -> OsStatus;
    fn AudioQueueStart(queue: Queue, start_time: *const c_void) -> OsStatus;
    fn AudioQueueDispose(queue: Queue, immediate: u8) -> OsStatus;
}

/// What the system's thread and ours share: the buffers it has finished with and how many frames
/// that is.
struct Shared {
    bytes_per_frame: u64,
    state: Mutex<State>,
    freed: Condvar,
}

struct State {
    free: Vec<usize>,
    /// Frames of finished buffers, counted when the system hands each back.
    played: u64,
}

/// Called on the system's thread when a buffer has been played.
unsafe extern "C" fn finished(user: *mut c_void, _queue: Queue, buffer: *mut QueueBuffer) {
    // SAFETY: `user` is the pointer of the Arc that `Output` keeps alive until the queue is
    // disposed (which waits for callbacks in flight), and `buffer` is one of ours.
    let shared = unsafe { &*user.cast::<Shared>() };
    let bytes = unsafe { (*buffer).byte_size };
    if let Ok(mut state) = shared.state.lock() {
        state.free.push(buffer as usize);
        state.played += u64::from(bytes) / shared.bytes_per_frame;
    }
    shared.freed.notify_all();
}

struct Output {
    queue: Queue,
    shared: Arc<Shared>,
    rate: u32,
    channels: u16,
    /// Frames handed to the queue since it was built.
    written: u64,
}

// SAFETY: the queue is used from the one thread that owns the Output; the system's thread only
// touches the `Shared` behind its lock.
unsafe impl Send for Output {}

pub fn open(rate: u32, channels: u16) -> Result<Box<dyn Sink>, String> {
    if channels == 0 || channels > 2 {
        return Err(
            "the sound device takes one or two channels (more are mixed down before this)"
                .to_owned(),
        );
    }
    Ok(Box::new(Output::build(rate, channels)?))
}

impl Output {
    fn build(rate: u32, channels: u16) -> Result<Self, String> {
        let bytes_per_frame = 4 * u32::from(channels);
        let format = StreamDescription {
            sample_rate: f64::from(rate),
            format_id: LINEAR_PCM,
            format_flags: FLOAT_PACKED,
            bytes_per_packet: bytes_per_frame,
            frames_per_packet: 1,
            bytes_per_frame,
            channels_per_frame: u32::from(channels),
            bits_per_channel: 32,
            reserved: 0,
        };
        let shared = Arc::new(Shared {
            bytes_per_frame: u64::from(bytes_per_frame),
            state: Mutex::new(State {
                free: Vec::new(),
                played: 0,
            }),
            freed: Condvar::new(),
        });
        let mut queue: Queue = std::ptr::null_mut();
        // SAFETY: a valid format and out-pointer. The user data is the Arc's pointer, which this
        // Output keeps alive until the queue is disposed. Null run loop: the system calls back on
        // a thread of its own.
        let status = unsafe {
            AudioQueueNewOutput(
                &format,
                finished,
                Arc::as_ptr(&shared).cast_mut().cast(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                &mut queue,
            )
        };
        if status != 0 || queue.is_null() {
            return Err(format!(
                "could not open the sound device (macOS error {status})"
            ));
        }
        let output = Self {
            queue,
            shared,
            rate,
            channels,
            written: 0,
        };
        let bytes = (rate / BUFFERS_PER_SECOND).max(1) * bytes_per_frame;
        for _ in 0..BUFFERS {
            let mut buffer: *mut QueueBuffer = std::ptr::null_mut();
            // SAFETY: a live queue and a valid out-pointer. On failure `output` drops and
            // disposes the queue.
            let status = unsafe { AudioQueueAllocateBuffer(queue, bytes, &mut buffer) };
            if status != 0 || buffer.is_null() {
                return Err(format!(
                    "the sound device refused a buffer (macOS error {status})"
                ));
            }
            if let Ok(mut state) = output.shared.state.lock() {
                state.free.push(buffer as usize);
            }
        }
        // SAFETY: a live queue; null start time means now. With nothing queued it waits for data.
        let status = unsafe { AudioQueueStart(queue, std::ptr::null()) };
        if status != 0 {
            return Err(format!(
                "could not start the sound device (macOS error {status})"
            ));
        }
        Ok(output)
    }

    /// The next buffer the system has finished with, waiting for one.
    fn take_free(&self) -> Result<*mut QueueBuffer, String> {
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| "sound state poisoned")?;
        let mut waited = 0;
        loop {
            if let Some(buffer) = state.free.pop() {
                return Ok(buffer as *mut QueueBuffer);
            }
            let (next, timeout) = self
                .shared
                .freed
                .wait_timeout(state, Duration::from_millis(100))
                .map_err(|_| "sound state poisoned")?;
            state = next;
            if timeout.timed_out() {
                waited += 1;
                // A queue that returns nothing for several seconds has stopped.
                if waited > 50 {
                    return Err("the sound device stopped answering".to_owned());
                }
            }
        }
    }
}

impl Sink for Output {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let channels = usize::from(self.channels);
        let per_buffer = (self.rate / BUFFERS_PER_SECOND).max(1) as usize * channels;
        for chunk in samples.chunks(per_buffer) {
            let buffer = self.take_free()?;
            // SAFETY: one of our buffers, with room for `per_buffer` samples, which the system
            // has handed back and so is not reading.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    chunk.as_ptr(),
                    (*buffer).data.cast::<f32>(),
                    chunk.len(),
                );
                (*buffer).byte_size = (chunk.len() * 4) as u32;
            }
            // SAFETY: a live queue and a buffer filled above.
            let status =
                unsafe { AudioQueueEnqueueBuffer(self.queue, buffer, 0, std::ptr::null()) };
            if status != 0 {
                return Err(format!(
                    "the sound device stopped answering (macOS error {status})"
                ));
            }
            self.written += (chunk.len() / channels) as u64;
        }
        Ok(())
    }

    fn latency_frames(&mut self) -> u64 {
        let played = self.shared.state.lock().map_or(0, |state| state.played);
        // Whole buffers: a buffer being played counts as queued until it ends.
        self.written.saturating_sub(played)
    }

    fn flush(&mut self) {
        // Dispose of the queue (which drops what is queued at once) and build another.
        if let Ok(fresh) = Self::build(self.rate, self.channels) {
            *self = fresh;
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: a live queue, disposed once; immediate, so nothing queued plays on and no
        // callback runs after this returns.
        unsafe { AudioQueueDispose(self.queue, 1) };
    }
}
