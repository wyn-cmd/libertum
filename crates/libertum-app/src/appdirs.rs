//! Where Libertum keeps its settings and its data (recovery snapshots, added templates, the
//! personal word list), per system:
//!
//! | System  | Settings (`config_dir`)                         | Data (`data_dir`)                           |
//! |---------|-----------------------------------------------|-------------------------------------------|
//! | Linux   | `$XDG_CONFIG_HOME` or `~/.config`, `/libertum`   | `$XDG_DATA_HOME` or `~/.local/share`, `/libertum` |
//! | macOS   | `~/Library/Application Support/Libertum.Libertum` | the same folder                           |
//! | Windows | `{Roaming AppData}\Libertum\Libertum\config`      | `{Roaming AppData}\Libertum\Libertum\data`      |
//!
//! These are exactly the folders the `directories` crate chose for `ProjectDirs::from("", "Libertum",
//! "Libertum")`, which this replaces (it pulled in a library under the MPL-2.0 for the Linux
//! user-folder lookup, which Libertum never used), so nobody's settings or snapshots move. The
//! rules are kept as small functions that take what they need as arguments, so every system's
//! rule is tested on every system.

use std::path::{Path, PathBuf};

/// The settings folder, or `None` when the system has no home folder to put it in.
pub fn config_dir() -> Option<PathBuf> {
    imp::config_dir()
}

/// The data folder, or `None` when the system has no home folder to put it in.
pub fn data_dir() -> Option<PathBuf> {
    imp::data_dir()
}

/// The Linux rule: the XDG folder if the variable holds an absolute path (an empty or relative
/// one is ignored, as the specification says), else `fallback` under the home folder, then the
/// program's own folder, lower case.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn xdg_project_dir(variable: Option<std::ffi::OsString>, home: &Path, fallback: &str) -> PathBuf {
    variable
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
        .join("libertum")
}

/// The macOS rule: one folder for settings and data, named like a bundle identifier with no
/// qualifier (organisation then application, joined by a dot).
#[cfg(any(test, target_os = "macos"))]
fn mac_project_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support")
        .join("Libertum.Libertum")
}

/// The Windows rule: under the roaming application-data folder, organisation then application,
/// then `config` or `data`.
#[cfg(any(test, target_os = "windows"))]
fn windows_project_dir(roaming_app_data: &Path, leaf: &str) -> PathBuf {
    roaming_app_data
        .join("Libertum")
        .join("Libertum")
        .join(leaf)
}

/// The home folder on Linux and macOS: `$HOME` unless it is unset or empty, then the account
/// database's entry for this user.
#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(account_home)
}

#[cfg(all(unix, any(target_os = "linux", target_os = "macos")))]
fn account_home() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStringExt;

    // A long account entry needs a bigger buffer: ask again, up to a sensible limit.
    let mut size = match unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) } {
        n if n < 0 => 512,
        n => n as usize,
    };
    for _ in 0..6 {
        let mut buffer = vec![0 as libc::c_char; size];
        // SAFETY: zeroed is a valid (empty) passwd; the buffer outlives the call and its length is
        // passed; `found` is only read when the call says it succeeded.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE {
            size *= 2;
            continue;
        }
        if status != 0 || found.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: on success pw_dir points to a NUL-terminated string inside `buffer`.
        let bytes = unsafe { CStr::from_ptr(entry.pw_dir) }.to_bytes();
        return if bytes.is_empty() {
            None
        } else {
            Some(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
        };
    }
    None
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn account_home() -> Option<PathBuf> {
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{home_dir, xdg_project_dir};
    use std::path::PathBuf;

    pub fn config_dir() -> Option<PathBuf> {
        let home = home_dir()?;
        Some(xdg_project_dir(
            std::env::var_os("XDG_CONFIG_HOME"),
            &home,
            ".config",
        ))
    }

    pub fn data_dir() -> Option<PathBuf> {
        let home = home_dir()?;
        Some(xdg_project_dir(
            std::env::var_os("XDG_DATA_HOME"),
            &home,
            ".local/share",
        ))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{home_dir, mac_project_dir};
    use std::path::PathBuf;

    pub fn config_dir() -> Option<PathBuf> {
        Some(mac_project_dir(&home_dir()?))
    }

    pub fn data_dir() -> Option<PathBuf> {
        config_dir()
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::windows_project_dir;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    /// A `GUID`.
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    /// `FOLDERID_RoamingAppData`, {3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}.
    const ROAMING_APP_DATA: Guid = Guid {
        data1: 0x3EB6_85DB,
        data2: 0x65F9,
        data3: 0x4CF6,
        data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
    };

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            folder: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *const c_void);
    }

    /// The roaming application-data folder as the system knows it (which a policy can move, so
    /// the `%APPDATA%` variable is not used).
    fn roaming_app_data() -> Option<PathBuf> {
        let mut path: *mut u16 = std::ptr::null_mut();
        // SAFETY: a valid folder id and out-pointer; flags 0 and no token mean the current user.
        let status =
            unsafe { SHGetKnownFolderPath(&ROAMING_APP_DATA, 0, std::ptr::null_mut(), &mut path) };
        let result = if status == 0 && !path.is_null() {
            // SAFETY: on success `path` is a NUL-terminated UTF-16 string the system allocated.
            let mut length = 0;
            while unsafe { *path.add(length) } != 0 {
                length += 1;
            }
            let wide = unsafe { std::slice::from_raw_parts(path, length) };
            Some(PathBuf::from(std::ffi::OsString::from_wide(wide)))
        } else {
            None
        };
        // SAFETY: the system asks the caller to free the string, success or not (null is fine).
        unsafe { CoTaskMemFree(path.cast()) };
        result
    }

    pub fn config_dir() -> Option<PathBuf> {
        Some(windows_project_dir(&roaming_app_data()?, "config"))
    }

    pub fn data_dir() -> Option<PathBuf> {
        Some(windows_project_dir(&roaming_app_data()?, "data"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn xdg(variable: Option<&str>, home: &str, fallback: &str) -> PathBuf {
        xdg_project_dir(variable.map(OsString::from), Path::new(home), fallback)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_uses_the_xdg_folder_when_it_is_absolute() {
        assert_eq!(
            xdg(Some("/data/me"), "/home/me", ".local/share"),
            PathBuf::from("/data/me/libertum")
        );
    }

    #[test]
    fn linux_falls_back_to_the_home_folder() {
        assert_eq!(
            xdg(None, "/home/me", ".config"),
            PathBuf::from("/home/me/.config/libertum")
        );
        assert_eq!(
            xdg(None, "/home/me", ".local/share"),
            PathBuf::from("/home/me/.local/share/libertum")
        );
    }

    #[test]
    fn linux_ignores_an_empty_or_relative_xdg_folder() {
        for bad in ["", "relative/path", "./here", "~/x"] {
            assert_eq!(
                xdg(Some(bad), "/home/me", ".config"),
                PathBuf::from("/home/me/.config/libertum"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn linux_keeps_spaces_and_non_ascii_in_the_home_folder() {
        assert_eq!(
            xdg(None, "/home/Zoë Smith", ".config"),
            PathBuf::from("/home/Zoë Smith/.config/libertum")
        );
    }

    #[test]
    fn macos_is_one_folder_named_like_a_bundle_identifier() {
        assert_eq!(
            mac_project_dir(Path::new("/Users/Alice")),
            PathBuf::from("/Users/Alice/Library/Application Support/Libertum.Libertum")
        );
    }

    #[test]
    fn windows_has_a_folder_each_for_settings_and_data() {
        let roaming = Path::new("C:\\Users\\Alice\\AppData\\Roaming");
        let config = windows_project_dir(roaming, "config");
        let data = windows_project_dir(roaming, "data");
        assert_eq!(
            config,
            roaming.join("Libertum").join("Libertum").join("config")
        );
        assert_eq!(data, roaming.join("Libertum").join("Libertum").join("data"));
        assert_ne!(config, data);
    }

    /// The real answer on whatever system the tests run on: a folder named for the program.
    #[test]
    fn the_real_folders_exist_as_paths_and_differ_only_where_they_should() {
        let (config, data) = (config_dir(), data_dir());
        // A machine with no home folder at all (a bare container) has neither; otherwise both.
        assert_eq!(config.is_some(), data.is_some());
        if let (Some(config), Some(data)) = (config, data) {
            assert!(config.is_absolute() && data.is_absolute());
            let named = |path: &Path| {
                path.components().any(|part| {
                    let part = part.as_os_str().to_string_lossy().to_lowercase();
                    part.contains("libertum")
                })
            };
            assert!(named(&config) && named(&data));
            if cfg!(target_os = "macos") {
                assert_eq!(config, data);
            } else {
                assert_ne!(config, data);
            }
        }
    }
}
