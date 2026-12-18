//! Windows output through the multimedia API (winmm `waveOut`), which every Windows has. It is
//! declared by hand and linked as a system library, so building needs no SDK headers.
//!
//! Playback is a ring of small buffers of 32-bit float samples (16-bit if the driver will not
//! take float). `write` waits for a free one, which
//! paces the clip to real time, and no callback is needed: the driver marks a buffer done and
//! that flag is polled. The queue holds about a quarter of a second, so Pause and seek are quick.

use super::Sink;
use std::ffi::c_void;
use std::time::Duration;

type Handle = *mut c_void;

const WAVE_MAPPER: u32 = u32::MAX;
const CALLBACK_NULL: u32 = 0;
const CALLBACK_EVENT: u32 = 0x0005_0000;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WHDR_DONE: u32 = 1;
const TIME_SAMPLES: u32 = 2;
const MMSYSERR_NOERROR: u32 = 0;
/// Buffers in the ring, and how long each plays: 4 x 1/16 s is a quarter of a second.
const BUFFERS: usize = 4;
const BUFFERS_PER_SECOND: u32 = 16;

/// `WAVEFORMATEX`, which Windows declares packed.
#[repr(C, packed)]
struct WaveFormat {
    tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    extra_size: u16,
}

/// `WAVEHDR`.
#[repr(C)]
struct WaveHeader {
    data: *mut u8,
    length: u32,
    bytes_recorded: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: *mut WaveHeader,
    reserved: usize,
}

/// `MMTIME`, packed; only the sample count of its union is used.
#[repr(C, packed)]
struct MmTime {
    kind: u32,
    value: u32,
    _rest: [u8; 4],
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn waveOutOpen(
        out: *mut Handle,
        device: u32,
        format: *const WaveFormat,
        callback: usize,
        instance: usize,
        flags: u32,
    ) -> u32;
    fn waveOutPrepareHeader(wave: Handle, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutUnprepareHeader(wave: Handle, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutWrite(wave: Handle, header: *mut WaveHeader, size: u32) -> u32;
    fn waveOutReset(wave: Handle) -> u32;
    fn waveOutClose(wave: Handle) -> u32;
    fn waveOutGetPosition(wave: Handle, time: *mut MmTime, size: u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        attributes: *mut c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> Handle;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
}

/// One buffer of the ring. Boxed so the header's address never changes while the driver holds it.
struct Slot {
    header: WaveHeader,
    /// The samples as the device takes them: one of these is in use, the other is empty.
    floats: Vec<f32>,
    pcm: Vec<i16>,
    /// Prepared with the driver (and so to be unprepared before reuse or close).
    prepared: bool,
}

struct WaveOut {
    wave: Handle,
    /// Auto-reset event signalled by the driver when a buffer completes (`CALLBACK_EVENT`).
    event: Handle,
    slots: Vec<Slot>,
    next: usize,
    channels: usize,
    /// Float samples if true, else 16-bit.
    float: bool,
    /// Samples (not frames) one slot holds.
    capacity: usize,
    /// Frames handed to the driver since the open or the last flush.
    written: u64,
}

// SAFETY: the handle and the buffers are used from the one thread that owns the WaveOut.
unsafe impl Send for WaveOut {}

pub fn open(rate: u32, channels: u16) -> Result<Box<dyn Sink>, String> {
    if channels == 0 || channels > 2 {
        return Err(
            "the sound device takes one or two channels (more are mixed down before this)"
                .to_owned(),
        );
    }
    // SAFETY: creates an unnamed auto-reset event; null is handled by falling back to polling.
    let event = unsafe { CreateEventW(std::ptr::null_mut(), 0, 0, std::ptr::null()) };
    // Float first: no loss in the conversion. Some drivers refuse it, so fall back to 16-bit.
    let (wave, float) = match open_wave(rate, channels, true, event) {
        Ok(wave) => (wave, true),
        Err(_) => match open_wave(rate, channels, false, event) {
            Ok(wave) => (wave, false),
            Err(err) => {
                if !event.is_null() {
                    // SAFETY: valid event handle we created above.
                    unsafe { CloseHandle(event) };
                }
                return Err(err);
            }
        },
    };
    let capacity = (rate / BUFFERS_PER_SECOND).max(1) as usize * usize::from(channels);
    let slots = (0..BUFFERS)
        .map(|_| Slot {
            header: WaveHeader {
                data: std::ptr::null_mut(),
                length: 0,
                bytes_recorded: 0,
                user: 0,
                flags: 0,
                loops: 0,
                next: std::ptr::null_mut(),
                reserved: 0,
            },
            floats: if float {
                vec![0.0; capacity]
            } else {
                Vec::new()
            },
            pcm: if float { Vec::new() } else { vec![0; capacity] },
            prepared: false,
        })
        .collect();
    Ok(Box::new(WaveOut {
        wave,
        event,
        slots,
        next: 0,
        channels: usize::from(channels),
        float,
        capacity,
        written: 0,
    }))
}

/// Opens the default output for float or 16-bit samples.
fn open_wave(rate: u32, channels: u16, float: bool, event: Handle) -> Result<Handle, String> {
    let bytes = if float { 4 } else { 2 };
    let block = bytes * u32::from(channels);
    let format = WaveFormat {
        tag: if float {
            WAVE_FORMAT_IEEE_FLOAT
        } else {
            WAVE_FORMAT_PCM
        },
        channels,
        samples_per_sec: rate,
        avg_bytes_per_sec: rate * block,
        block_align: block as u16,
        bits_per_sample: (bytes * 8) as u16,
        extra_size: 0,
    };
    let mut wave: Handle = std::ptr::null_mut();
    let (callback, flags) = if event.is_null() {
        (0, CALLBACK_NULL)
    } else {
        (event as usize, CALLBACK_EVENT)
    };
    // SAFETY: a valid out-pointer, format and optional event handle.
    let status = unsafe { waveOutOpen(&mut wave, WAVE_MAPPER, &format, callback, 0, flags) };
    if status != MMSYSERR_NOERROR || wave.is_null() {
        return Err(format!(
            "could not open the sound device (Windows error {status})"
        ));
    }
    Ok(wave)
}

impl WaveOut {
    const HEADER_SIZE: u32 = std::mem::size_of::<WaveHeader>() as u32;

    /// Whether the driver has finished with slot `index` (or it was never queued).
    fn is_free(&self, index: usize) -> bool {
        let slot = &self.slots[index];
        if !slot.prepared {
            return true;
        }
        // SAFETY: a valid header; the driver sets this flag from its own thread, so it is read
        // volatile.
        let flags = unsafe { std::ptr::read_volatile(&raw const slot.header.flags) };
        flags & WHDR_DONE != 0
    }

    fn release(&mut self, index: usize) {
        let wave = self.wave;
        let slot = &mut self.slots[index];
        if slot.prepared {
            // SAFETY: a header prepared on this handle and no longer queued.
            unsafe { waveOutUnprepareHeader(wave, &mut slot.header, Self::HEADER_SIZE) };
            slot.prepared = false;
        }
    }
}

impl Sink for WaveOut {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let capacity = self.capacity - self.capacity % self.channels;
        for chunk in samples.chunks(capacity) {
            // Wait for the next slot in turn: the driver plays them in the order they were queued.
            let index = self.next;
            while !self.is_free(index) {
                if !self.event.is_null() {
                    // SAFETY: valid event handle; 100 ms timeout guards against missed signals.
                    unsafe { WaitForSingleObject(self.event, 100) };
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            self.release(index);
            let wave = self.wave;
            let slot = &mut self.slots[index];
            if self.float {
                // Float out of range is clipped by the system mixer, but keep it sane.
                for (out, sample) in slot.floats.iter_mut().zip(chunk) {
                    *out = sample.clamp(-1.0, 1.0);
                }
                slot.header.data = slot.floats.as_mut_ptr().cast();
                slot.header.length = (chunk.len() * 4) as u32;
            } else {
                for (out, sample) in slot.pcm.iter_mut().zip(chunk) {
                    *out = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                }
                slot.header.data = slot.pcm.as_mut_ptr().cast();
                slot.header.length = (chunk.len() * 2) as u32;
            }
            slot.header.flags = 0;
            // SAFETY: a header whose buffer lives as long as the slot, which outlives the queue
            // (the drop resets and unprepares before anything is freed).
            let status = unsafe { waveOutPrepareHeader(wave, &mut slot.header, Self::HEADER_SIZE) };
            if status != MMSYSERR_NOERROR {
                return Err(format!(
                    "the sound device refused a buffer (Windows error {status})"
                ));
            }
            slot.prepared = true;
            // SAFETY: a prepared header on a live handle.
            let status = unsafe { waveOutWrite(wave, &mut slot.header, Self::HEADER_SIZE) };
            if status != MMSYSERR_NOERROR {
                return Err(format!(
                    "the sound device stopped answering (Windows error {status})"
                ));
            }
            self.written += (chunk.len() / self.channels) as u64;
            self.next = (index + 1) % self.slots.len();
        }
        Ok(())
    }

    fn latency_frames(&mut self) -> u64 {
        let mut time = MmTime {
            kind: TIME_SAMPLES,
            value: 0,
            _rest: [0; 4],
        };
        // SAFETY: a live handle and a valid MMTIME of the size passed.
        let status = unsafe {
            waveOutGetPosition(self.wave, &mut time, std::mem::size_of::<MmTime>() as u32)
        };
        if status != MMSYSERR_NOERROR {
            return 0;
        }
        let kind = time.kind;
        if kind != TIME_SAMPLES {
            // The driver answered in other units: count what is queued instead.
            let bytes = if self.float { 4 } else { 2 };
            return (0..self.slots.len())
                .filter(|index| !self.is_free(*index))
                .map(|index| {
                    (self.slots[index].header.length as usize / bytes / self.channels) as u64
                })
                .sum();
        }
        let played = u64::from(time.value);
        self.written.saturating_sub(played)
    }

    fn flush(&mut self) {
        // SAFETY: a live handle. Reset returns every queued buffer and sets the position to 0.
        unsafe { waveOutReset(self.wave) };
        for index in 0..self.slots.len() {
            self.release(index);
        }
        self.written = 0;
        self.next = 0;
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        // Reset first so nothing queued plays on, then give every buffer back before closing:
        // the handle cannot be closed while a header is still prepared.
        // SAFETY: a live handle, closed once.
        unsafe { waveOutReset(self.wave) };
        for index in 0..self.slots.len() {
            self.release(index);
        }
        // SAFETY: as above.
        unsafe { waveOutClose(self.wave) };
        if !self.event.is_null() {
            // SAFETY: valid event handle owned by this WaveOut, closed after waveOutClose.
            unsafe { CloseHandle(self.event) };
        }
    }
}
