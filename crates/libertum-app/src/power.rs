//! Lower scheduling priority for work nobody is waiting on.
//!
//! Pagination, paragraph shaping and page rastering are throughput jobs: finishing them a little
//! later costs nothing the writer can see, but running them on a performance core at full speed
//! costs battery. Each platform has a way to say so, and each is a request the system may ignore:
//!
//! - Linux: a higher nice value for the calling thread (per thread, not per process).
//! - macOS: a quality-of-service class, which steers the thread towards efficiency cores.
//! - Windows: a lower thread priority, and for [`Level::Background`] also execution-speed
//!   throttling ("EcoQoS"), which does the same on hybrid CPUs.
//!
//! Failure is ignored: the thread simply keeps its normal priority.

/// How far to lower the calling thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Work the writer will see soon (page bitmaps for the viewport): only slightly lowered, so
    /// it still keeps up when the machine is busy.
    Utility,
    /// Work nobody waits for (finishing pagination, shaping ahead of it).
    Background,
}

/// Lowers the calling thread. Call it first thing in a worker thread.
pub fn lower_current_thread(level: Level) {
    imp::lower(level);
}

/// [`lower_current_thread`] for [`Level::Background`], as a plain function a worker-start hook can
/// hold.
pub fn background() {
    lower_current_thread(Level::Background);
}

/// Whether the machine is currently running on battery power.
///
/// Cached so callers on hot paths (keystrokes, opening documents) pay no repeated OS queries.
/// The first lookup runs synchronously so startup heuristics see the true state. Subsequent
/// refreshes run on a background thread so a slow OS query (such as `pmset` on macOS) never
/// stalls the UI thread. Returns `false` on desktops, when plugged in, or when unknown.
pub fn on_battery() -> bool {
    const TTL: std::time::Duration = std::time::Duration::from_secs(30);
    struct CacheState {
        updated: std::time::Instant,
        value: bool,
        refreshing: bool,
    }
    static CACHE: std::sync::OnceLock<std::sync::Mutex<CacheState>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        std::sync::Mutex::new(CacheState {
            updated: std::time::Instant::now(),
            value: imp::on_battery(),
            refreshing: false,
        })
    });
    let now = std::time::Instant::now();
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let value = guard.value;
    if !guard.refreshing && now.saturating_duration_since(guard.updated) >= TTL {
        guard.refreshing = true;
        drop(guard);
        let spawned = std::thread::Builder::new()
            .name("libertum-power".into())
            .spawn(move || {
                lower_current_thread(Level::Background);
                let fresh = imp::on_battery();
                let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.value = fresh;
                guard.updated = std::time::Instant::now();
                guard.refreshing = false;
            });
        if spawned.is_err() {
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            guard.value = imp::on_battery();
            guard.updated = std::time::Instant::now();
            guard.refreshing = false;
            return guard.value;
        }
    }
    value
}

/// The nice value for a level (Linux).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn nice_for(level: Level) -> i32 {
    // Not 19: a thread that holds the layout lock and is starved of CPU makes the window wait
    // for it, so the gap to the UI thread is kept modest.
    match level {
        Level::Utility => 3,
        Level::Background => 10,
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Level, nice_for};

    pub fn lower(level: Level) {
        // SAFETY: `gettid` takes no arguments and returns the calling thread's id;
        // `setpriority` with `PRIO_PROCESS` and a thread id changes only that thread on Linux.
        unsafe {
            let tid = libc::syscall(libc::SYS_gettid);
            if tid > 0 {
                let _ = libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice_for(level));
            }
        }
    }

    pub fn on_battery() -> bool {
        runs_on_battery(std::path::Path::new("/sys/class/power_supply"))
    }

    pub(super) fn runs_on_battery(supplies: &std::path::Path) -> bool {
        let Ok(entries) = std::fs::read_dir(supplies) else {
            return false;
        };
        let mut discharging = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = std::fs::read_to_string(path.join("type")) else {
                continue;
            };
            // The battery of a wireless mouse or keyboard says nothing about the computer.
            if std::fs::read_to_string(path.join("scope")).is_ok_and(|s| s.trim() == "Device") {
                continue;
            }
            match kind.trim() {
                "Mains" => {
                    if let Ok(online) = std::fs::read_to_string(path.join("online"))
                        && online.trim() == "1"
                    {
                        return false;
                    }
                }
                "Battery" => {
                    if let Ok(status) = std::fs::read_to_string(path.join("status"))
                        && status.trim() == "Discharging"
                    {
                        discharging = true;
                    }
                }
                _ => {}
            }
        }
        discharging
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::Level;

    pub fn lower(level: Level) {
        let class = match level {
            Level::Utility => libc::qos_class_t::QOS_CLASS_UTILITY,
            Level::Background => libc::qos_class_t::QOS_CLASS_BACKGROUND,
        };
        // SAFETY: sets the QoS class of the calling thread; no pointers are involved.
        let _ = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
    }

    pub fn on_battery() -> bool {
        let Ok(out) = std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
        else {
            return false;
        };
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("Battery Power")
    }
}

#[cfg(windows)]
mod imp {
    use super::Level;
    use std::ffi::c_void;

    const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
    /// `THREAD_INFORMATION_CLASS::ThreadPowerThrottling`.
    const THREAD_POWER_THROTTLING: i32 = 3;
    const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
    const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;

    #[repr(C)]
    struct ThreadPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        fn SetThreadInformation(
            thread: *mut c_void,
            class: i32,
            information: *const c_void,
            size: u32,
        ) -> i32;
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }

    pub fn on_battery() -> bool {
        let mut status = SystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 0,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        // SAFETY: `status` is a valid `SYSTEM_POWER_STATUS` out-pointer.
        unsafe { GetSystemPowerStatus(&mut status) != 0 && status.ac_line_status == 0 }
    }

    pub fn lower(level: Level) {
        // SAFETY: `GetCurrentThread` returns a pseudo handle that needs no closing; the state
        // struct outlives the call and its size is passed with it.
        unsafe {
            let thread = GetCurrentThread();
            let _ = SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL);
            if level == Level::Background {
                let state = ThreadPowerThrottlingState {
                    version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                    control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                    state_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                };
                let _ = SetThreadInformation(
                    thread,
                    THREAD_POWER_THROTTLING,
                    (&state as *const ThreadPowerThrottlingState).cast(),
                    std::mem::size_of::<ThreadPowerThrottlingState>() as u32,
                );
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use super::Level;

    pub fn lower(_level: Level) {}

    pub fn on_battery() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowering_a_thread_never_panics_and_background_is_the_lower_of_the_two() {
        std::thread::spawn(|| {
            lower_current_thread(Level::Utility);
            lower_current_thread(Level::Background);
        })
        .join()
        .expect("a worker can lower itself");
        assert!(nice_for(Level::Background) > nice_for(Level::Utility));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_battery_of_a_mouse_is_not_the_computers() {
        let dir = std::env::temp_dir().join(format!("libertum-power-{}", std::process::id()));
        let supply = |name: &str, files: &[(&str, &str)]| {
            let supply = dir.join(name);
            std::fs::create_dir_all(&supply).expect("directory");
            for (file, text) in files {
                std::fs::write(supply.join(file), text).expect("file");
            }
        };
        let battery = [("type", "Battery\n"), ("status", "Discharging\n")];
        supply("hidpp_battery_0", &battery);
        supply("hidpp_battery_0", &[("scope", "Device\n")]);
        assert!(!imp::runs_on_battery(&dir));
        supply("BAT0", &battery);
        assert!(imp::runs_on_battery(&dir));
        supply("AC", &[("type", "Mains\n"), ("online", "1\n")]);
        assert!(!imp::runs_on_battery(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_only_the_calling_thread_is_lowered() {
        let nice_of_current = || unsafe {
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::getpriority(libc::PRIO_PROCESS, tid)
        };
        let before = nice_of_current();
        let (in_worker, in_worker_before) = std::thread::spawn(move || {
            let was = nice_of_current();
            lower_current_thread(Level::Background);
            (nice_of_current(), was)
        })
        .join()
        .expect("worker");
        assert_eq!(in_worker, in_worker_before.max(nice_for(Level::Background)));
        assert_eq!(
            nice_of_current(),
            before,
            "the test's own thread keeps its priority"
        );
    }
}
