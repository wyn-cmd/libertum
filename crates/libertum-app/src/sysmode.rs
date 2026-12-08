//! Light or dark mode when the system's own signal is missing (Linux only).
//!
//! The first choice everywhere is what Iced reports: AppKit on macOS, the UISettings API on
//! Windows and the `org.freedesktop.appearance` `color-scheme` setting of the desktop portal on
//! Linux, which GNOME, KDE Plasma and Cutefish all provide when their portal is installed and which
//! also announces changes. When that answers "no preference" (or nothing, because no portal is
//! running), `detect` asks the desktop itself:
//!
//! * **GNOME**: `gsettings` `org.gnome.desktop.interface` `color-scheme` (`prefer-dark`,
//!   `prefer-light`), else whether `gtk-theme` is a dark variant.
//! * **KDE Plasma**: `kdeglobals` in the user's config folder: the window background of the active
//!   colour scheme (dark if it is darker than middle grey), else a scheme name containing "dark".
//! * **Cutefish**: the `isDarkMode` property of `org.cutefish.Services.Appearance` on the session bus
//!   (read with `busctl` or `gdbus`), else `DarkMode` under `[Appearance]` in
//!   `cutefish/services.conf` in the config folder.
//!
//! Everything the outside world supplies (environment, files, commands) goes through [`Probe`], so
//! each desktop's logic is tested on every system with a stand-in.

#[cfg(any(test, target_os = "linux"))]
use std::path::{Path, PathBuf};

#[cfg(any(test, target_os = "linux"))]
/// What detection may ask the machine.
pub trait Probe {
    /// An environment variable, if set and not empty.
    fn env(&self, name: &str) -> Option<String>;
    /// A small text file.
    fn read(&self, path: &Path) -> Option<String>;
    /// Runs a program and returns its standard output if it ran and succeeded in good time.
    fn run(&self, program: &str, args: &[&str]) -> Option<String>;
}

/// Whether the desktop says dark (`Some(true)`) or light (`Some(false)`); `None` if it cannot
/// be told. Always `None` off Linux.
pub fn detect() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        detect_with(&System)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The desktops `XDG_CURRENT_DESKTOP` (a colon-separated list, any case) names, with
/// `DESKTOP_SESSION` and `KDE_FULL_SESSION` as backups.
#[cfg(any(test, target_os = "linux"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Desktops {
    gnome: bool,
    kde: bool,
    cutefish: bool,
}

#[cfg(any(test, target_os = "linux"))]
fn desktops(probe: &dyn Probe) -> Desktops {
    let mut names = probe.env("XDG_CURRENT_DESKTOP").unwrap_or_default();
    names.push(':');
    names.push_str(&probe.env("DESKTOP_SESSION").unwrap_or_default());
    let names = names.to_lowercase();
    let has = |word: &str| names.split([':', '-', ' ']).any(|part| part == word);
    Desktops {
        gnome: has("gnome") || has("ubuntu"),
        kde: has("kde") || has("plasma") || probe.env("KDE_FULL_SESSION").is_some(),
        cutefish: has("cutefish"),
    }
}

#[cfg(any(test, target_os = "linux"))]
pub fn detect_with(probe: &dyn Probe) -> Option<bool> {
    let found = desktops(probe);
    let config = config_home(probe);
    let mut answer = None;
    if found.cutefish {
        answer = cutefish(probe, config.as_deref());
    }
    if answer.is_none() && found.kde {
        answer = config
            .as_ref()
            .and_then(|dir| probe.read(&dir.join("kdeglobals")))
            .and_then(|text| kdeglobals_dark(&text));
    }
    // GNOME's setting is also the one most other desktops keep up to date, so it is the last
    // resort for them too.
    if answer.is_none() {
        answer = gnome(probe);
    }
    answer
}

/// `$XDG_CONFIG_HOME` if it is an absolute path, else `$HOME/.config`.
#[cfg(any(test, target_os = "linux"))]
fn config_home(probe: &dyn Probe) -> Option<PathBuf> {
    probe
        .env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            probe
                .env("HOME")
                .map(|home| PathBuf::from(home).join(".config"))
        })
}

#[cfg(any(test, target_os = "linux"))]
fn gnome(probe: &dyn Probe) -> Option<bool> {
    let ask = |key: &str| probe.run("gsettings", &["get", "org.gnome.desktop.interface", key]);
    gnome_dark(ask("color-scheme").as_deref(), ask("gtk-theme").as_deref())
}

#[cfg(any(test, target_os = "linux"))]
fn cutefish(probe: &dyn Probe, config: Option<&Path>) -> Option<bool> {
    probe
        .run(
            "busctl",
            &[
                "--user",
                "get-property",
                "org.cutefish.Services",
                "/org/cutefish/Services/Appearance",
                "org.cutefish.Services.Appearance",
                "isDarkMode",
            ],
        )
        .and_then(|out| busctl_bool(&out))
        .or_else(|| {
            probe
                .run(
                    "gdbus",
                    &[
                        "call",
                        "--session",
                        "--dest",
                        "org.cutefish.Services",
                        "--object-path",
                        "/org/cutefish/Services/Appearance",
                        "--method",
                        "org.freedesktop.DBus.Properties.Get",
                        "org.cutefish.Services.Appearance",
                        "isDarkMode",
                    ],
                )
                .and_then(|out| gdbus_bool(&out))
        })
        .or_else(|| {
            config
                .and_then(|dir| probe.read(&dir.join("cutefish/services.conf")))
                .and_then(|text| ini_value(&text, "Appearance", "DarkMode"))
                .and_then(|value| parse_bool(&value))
        })
}

/// `color-scheme` and `gtk-theme` as `gsettings get` prints them (`'prefer-dark'`).
#[cfg(any(test, target_os = "linux"))]
fn gnome_dark(color_scheme: Option<&str>, gtk_theme: Option<&str>) -> Option<bool> {
    let unquote = |text: &str| {
        text.trim()
            .trim_matches('\'')
            .trim_matches('"')
            .to_lowercase()
    };
    match color_scheme.map(unquote).as_deref() {
        Some("prefer-dark") => return Some(true),
        Some("prefer-light") => return Some(false),
        // "default" (and a key an older GNOME does not have) leave it to the theme's name.
        _ => {}
    }
    gtk_theme
        .map(unquote)
        .filter(|name| !name.is_empty())
        .map(|name| name.contains("dark"))
}

/// A `kdeglobals` file: dark if the window background is darker than middle grey, else if the
/// scheme's name says dark.
#[cfg(any(test, target_os = "linux"))]
fn kdeglobals_dark(text: &str) -> Option<bool> {
    let background =
        ini_value(text, "Colors:Window", "BackgroundNormal").and_then(|v| parse_colour(&v));
    if let Some((r, g, b)) = background {
        let luma = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
        return Some(luma < 128.0);
    }
    ini_value(text, "General", "ColorScheme").map(|name| name.to_lowercase().contains("dark"))
}

/// `r,g,b` (what KDE writes) or `#rrggbb`.
#[cfg(any(test, target_os = "linux"))]
fn parse_colour(value: &str) -> Option<(u8, u8, u8)> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() != 6 {
            return None;
        }
        let part = |range: std::ops::Range<usize>| u8::from_str_radix(hex.get(range)?, 16).ok();
        return Some((part(0..2)?, part(2..4)?, part(4..6)?));
    }
    let mut parts = value.split(',').map(|part| part.trim().parse::<u8>());
    let (r, g, b) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    Some((r, g, b))
}

/// The value of `key` in `[section]` of an INI file (QSettings and KConfig style), if any.
#[cfg(any(test, target_os = "linux"))]
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            inside = name == section;
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

#[cfg(any(test, target_os = "linux"))]
fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// `busctl get-property` prints `b true`.
#[cfg(any(test, target_os = "linux"))]
fn busctl_bool(out: &str) -> Option<bool> {
    let mut words = out.split_whitespace();
    (words.next() == Some("b")).then(|| words.next().and_then(parse_bool))?
}

/// `gdbus call ... Properties.Get` prints `(<true>,)`.
#[cfg(any(test, target_os = "linux"))]
fn gdbus_bool(out: &str) -> Option<bool> {
    let inner: String = out.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    parse_bool(&inner)
}

/// The real machine.
#[cfg(target_os = "linux")]
struct System;

#[cfg(target_os = "linux")]
impl Probe for System {
    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|value| !value.is_empty())
    }

    fn read(&self, path: &Path) -> Option<String> {
        // A settings file is small; refuse anything surprising rather than read it all.
        let meta = std::fs::metadata(path).ok()?;
        if meta.len() > 1_000_000 {
            return None;
        }
        std::fs::read_to_string(path).ok()
    }

    fn run(&self, program: &str, args: &[&str]) -> Option<String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    let mut out = String::new();
                    child
                        .stdout
                        .take()?
                        .take(64 * 1024)
                        .read_to_string(&mut out)
                        .ok()?;
                    return Some(out);
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A machine described by a few maps.
    #[derive(Default)]
    struct Fake {
        env: HashMap<&'static str, &'static str>,
        files: HashMap<&'static str, &'static str>,
        /// `program arg arg...` to its output; absent means the program is missing or failed.
        commands: HashMap<&'static str, &'static str>,
    }

    impl Probe for Fake {
        fn env(&self, name: &str) -> Option<String> {
            self.env.get(name).map(|v| (*v).to_owned())
        }
        fn read(&self, path: &Path) -> Option<String> {
            let key = path.to_string_lossy().replace('\\', "/");
            self.files.get(key.as_str()).map(|v| (*v).to_owned())
        }
        fn run(&self, program: &str, args: &[&str]) -> Option<String> {
            let line = format!("{program} {}", args.join(" "));
            self.commands.get(line.as_str()).map(|v| (*v).to_owned())
        }
    }

    const GS_SCHEME: &str = "gsettings get org.gnome.desktop.interface color-scheme";
    const GS_THEME: &str = "gsettings get org.gnome.desktop.interface gtk-theme";
    const CF_BUSCTL: &str = "busctl --user get-property org.cutefish.Services /org/cutefish/Services/Appearance org.cutefish.Services.Appearance isDarkMode";
    const CF_GDBUS: &str = "gdbus call --session --dest org.cutefish.Services --object-path /org/cutefish/Services/Appearance --method org.freedesktop.DBus.Properties.Get org.cutefish.Services.Appearance isDarkMode";

    fn machine(desktop: &'static str) -> Fake {
        let mut fake = Fake::default();
        fake.env.insert("XDG_CURRENT_DESKTOP", desktop);
        fake.env.insert("HOME", "/home/me");
        fake
    }

    #[test]
    fn desktops_are_read_from_the_usual_variables() {
        let one = |desktop: &'static str| desktops(&machine(desktop));
        assert!(one("GNOME").gnome);
        assert!(one("ubuntu:GNOME").gnome);
        assert!(one("KDE").kde);
        assert!(!one("X-Cinnamon").gnome);
        assert!(one("Cutefish").cutefish);
        assert!(one("cutefish").cutefish);
        let mut session = Fake::default();
        session.env.insert("DESKTOP_SESSION", "plasma");
        assert!(desktops(&session).kde);
        let mut old_kde = Fake::default();
        old_kde.env.insert("KDE_FULL_SESSION", "true");
        assert!(desktops(&old_kde).kde);
        assert_eq!(desktops(&Fake::default()), Desktops::default());
    }

    #[test]
    fn gnome_follows_the_colour_scheme_then_the_theme_name() {
        assert_eq!(gnome_dark(Some("'prefer-dark'\n"), None), Some(true));
        assert_eq!(
            gnome_dark(Some("'prefer-light'"), Some("'Adwaita-dark'")),
            Some(false)
        );
        assert_eq!(
            gnome_dark(Some("'default'"), Some("'Adwaita-dark'")),
            Some(true)
        );
        assert_eq!(
            gnome_dark(Some("'default'"), Some("'Adwaita'")),
            Some(false)
        );
        // GNOME before 42 has no colour-scheme key at all.
        assert_eq!(gnome_dark(None, Some("'Yaru-dark'")), Some(true));
        assert_eq!(gnome_dark(None, Some("'Yaru'")), Some(false));
        assert_eq!(gnome_dark(None, None), None);
        assert_eq!(gnome_dark(Some("'default'"), Some("''")), None);
    }

    #[test]
    fn gnome_is_asked_with_gsettings() {
        let mut dark = machine("GNOME");
        dark.commands.insert(GS_SCHEME, "'prefer-dark'\n");
        assert_eq!(detect_with(&dark), Some(true));
        let mut light = machine("GNOME");
        light.commands.insert(GS_SCHEME, "'default'\n");
        light.commands.insert(GS_THEME, "'Adwaita'\n");
        assert_eq!(detect_with(&light), Some(false));
        // No gsettings at all: unknown, not a guess.
        assert_eq!(detect_with(&machine("GNOME")), None);
    }

    #[test]
    fn kde_reads_the_window_background_of_the_colour_scheme() {
        let breeze_dark = "[General]\nColorScheme=BreezeDark\n\n[Colors:Window]\nBackgroundAlternate=49,54,59\nBackgroundNormal=32,35,38\nForegroundNormal=252,252,252\n";
        let breeze_light =
            "[General]\nColorScheme=BreezeLight\n[Colors:Window]\nBackgroundNormal=239,240,241\n";
        assert_eq!(kdeglobals_dark(breeze_dark), Some(true));
        assert_eq!(kdeglobals_dark(breeze_light), Some(false));
        // Only a name: trust it. A hex colour: read it. Neither: unknown.
        assert_eq!(
            kdeglobals_dark("[General]\nColorScheme=MyDarkTheme\n"),
            Some(true)
        );
        assert_eq!(
            kdeglobals_dark("[General]\nColorScheme=Breeze\n"),
            Some(false)
        );
        assert_eq!(
            kdeglobals_dark("[Colors:Window]\nBackgroundNormal=#1e1e1e\n"),
            Some(true)
        );
        assert_eq!(
            kdeglobals_dark("[Colors:Window]\nBackgroundNormal=#fafafa\n"),
            Some(false)
        );
        assert_eq!(kdeglobals_dark("[KDE]\nwidgetStyle=Breeze\n"), None);
        // A background that is not a colour falls back to the name.
        assert_eq!(
            kdeglobals_dark(
                "[General]\nColorScheme=BreezeDark\n[Colors:Window]\nBackgroundNormal=oops\n"
            ),
            Some(true)
        );
        // The same key in another section is not the one.
        assert_eq!(
            kdeglobals_dark("[Colors:View]\nBackgroundNormal=0,0,0\n"),
            None
        );
    }

    #[test]
    fn kde_uses_the_config_folder_and_falls_back_to_gsettings_last() {
        let mut kde = machine("KDE");
        kde.files.insert(
            "/home/me/.config/kdeglobals",
            "[Colors:Window]\nBackgroundNormal=20,20,20\n",
        );
        assert_eq!(detect_with(&kde), Some(true));
        let mut moved = machine("KDE");
        #[cfg(windows)]
        let (cfg_home, cfg_file) = (r"C:\cfg", "C:/cfg/kdeglobals");
        #[cfg(not(windows))]
        let (cfg_home, cfg_file) = ("/cfg", "/cfg/kdeglobals");
        moved.env.insert("XDG_CONFIG_HOME", cfg_home);
        moved.files.insert(
            cfg_file,
            "[Colors:Window]\nBackgroundNormal=250,250,250\n",
        );
        moved.files.insert(
            "/home/me/.config/kdeglobals",
            "[Colors:Window]\nBackgroundNormal=0,0,0\n",
        );
        assert_eq!(detect_with(&moved), Some(false));
        let mut relative = machine("KDE");
        relative.env.insert("XDG_CONFIG_HOME", "relative");
        relative.files.insert(
            "/home/me/.config/kdeglobals",
            "[Colors:Window]\nBackgroundNormal=0,0,0\n",
        );
        assert_eq!(detect_with(&relative), Some(true));
        // No kdeglobals: whatever gsettings says.
        let mut bare = machine("KDE");
        bare.commands.insert(GS_SCHEME, "'prefer-dark'");
        assert_eq!(detect_with(&bare), Some(true));
    }

    #[test]
    fn cutefish_asks_its_own_service_first() {
        assert_eq!(busctl_bool("b true\n"), Some(true));
        assert_eq!(busctl_bool("b false"), Some(false));
        assert_eq!(busctl_bool("s \"x\""), None);
        assert_eq!(gdbus_bool("(<true>,)\n"), Some(true));
        assert_eq!(gdbus_bool("(<false>,)"), Some(false));
        assert_eq!(gdbus_bool("(<'x'>,)"), None);

        let mut busctl = machine("Cutefish");
        busctl.commands.insert(CF_BUSCTL, "b true\n");
        busctl.files.insert(
            "/home/me/.config/cutefish/services.conf",
            "[Appearance]\nDarkMode=false\n",
        );
        assert_eq!(
            detect_with(&busctl),
            Some(true),
            "the live service beats the file"
        );

        let mut gdbus = machine("Cutefish");
        gdbus.commands.insert(CF_GDBUS, "(<false>,)\n");
        assert_eq!(detect_with(&gdbus), Some(false));
    }

    #[test]
    fn cutefish_falls_back_to_its_settings_file() {
        let mut file = machine("Cutefish");
        file.files.insert(
            "/home/me/.config/cutefish/services.conf",
            "[Appearance]\nAccentColor=0\nDarkMode=true\n\n[Battery]\nDarkMode=false\n",
        );
        assert_eq!(detect_with(&file), Some(true));
        let mut off = machine("Cutefish");
        off.files.insert(
            "/home/me/.config/cutefish/services.conf",
            "[Appearance]\nDarkMode=false\n",
        );
        assert_eq!(detect_with(&off), Some(false));
        // Nothing to go on: unknown, so Libertum says so rather than guessing.
        assert_eq!(detect_with(&machine("Cutefish")), None);
    }

    #[test]
    fn an_unknown_desktop_still_gets_gsettings() {
        let mut other = machine("XFCE");
        other.commands.insert(GS_SCHEME, "'prefer-dark'");
        assert_eq!(detect_with(&other), Some(true));
        assert_eq!(detect_with(&Fake::default()), None);
    }

    #[test]
    fn ini_parsing_handles_spacing_and_other_sections() {
        let text = "; note\n[A]\nk = 1\n[B]\n  k  =  2  \n[A]\nm=3\n";
        assert_eq!(ini_value(text, "B", "k").as_deref(), Some("2"));
        assert_eq!(ini_value(text, "A", "m").as_deref(), Some("3"));
        assert_eq!(ini_value(text, "C", "k"), None);
        assert_eq!(parse_colour("1, 2 ,3"), Some((1, 2, 3)));
        assert_eq!(parse_colour("300,1,1"), None);
        assert_eq!(parse_colour("#12345"), None);
    }

    /// The real machine: whatever it says, it must not hang or panic. (Run with `--nocapture` to see it.)
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_machine_answers_in_good_time() {
        let started = std::time::Instant::now();
        let answer = detect();
        println!("this machine says dark = {answer:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(6));
    }
}
