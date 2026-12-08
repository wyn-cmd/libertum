//! Settings > About: what Libertum is, which version this is, and the licence texts.
//!
//! The texts are files in `assets/notices/`, written by `tools/gen-notices.py` from the
//! repository's licence files and `cargo metadata`, and built into the program so they are always
//! there, offline, and match the version they ship in.

use crate::strings as s;

/// Where the source and the releases are.
pub const WEBSITE: &str = "https://github.com/wyn-cmd/libertum";

/// One of the licence texts the About section can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AboutText {
    /// Libertum's own licence.
    Libertum,
    /// The summary of what Libertum is built from, and the notices that need no more room.
    ThirdParty,
    /// The Mozilla Public License 2.0 and the libraries under it.
    Mpl,
    /// The spelling dictionaries' notices.
    Dictionaries,
    /// Every library, with its version and licence.
    Libraries,
}

impl AboutText {
    /// The order the buttons come in.
    pub const ALL: [Self; 5] = [
        Self::Libertum,
        Self::ThirdParty,
        Self::Mpl,
        Self::Dictionaries,
        Self::Libraries,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Libertum => s::ABOUT_LIBERTUM,
            Self::ThirdParty => s::ABOUT_THIRD_PARTY,
            Self::Mpl => s::ABOUT_MPL,
            Self::Dictionaries => s::ABOUT_DICTIONARIES,
            Self::Libraries => s::ABOUT_LIBRARIES,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Libertum => include_str!("../assets/notices/libertum.txt"),
            Self::ThirdParty => include_str!("../assets/notices/third-party.txt"),
            Self::Mpl => include_str!("../assets/notices/mpl-2.0.txt"),
            Self::Dictionaries => include_str!("../assets/notices/dictionaries.txt"),
            Self::Libraries => include_str!("../assets/notices/libraries.txt"),
        }
    }
}

/// The system this build runs on, as a person would name it.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    format!("{os} ({})", std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_is_there_and_is_the_right_one() {
        for text in AboutText::ALL {
            assert!(text.text().len() > 500, "{:?} is empty", text);
            assert!(!text.label().is_empty());
        }
        assert!(AboutText::Libertum.text().starts_with("MIT License"));
        assert!(
            AboutText::Mpl
                .text()
                .contains("Mozilla Public License Version 2.0")
        );
        assert!(AboutText::Mpl.text().contains("symphonia"));
        assert!(AboutText::Mpl.text().contains("spellbook"));
    }

    /// A text a screen has to lay out in one piece stays a size it can manage.
    #[test]
    fn no_text_is_too_long_to_show() {
        for text in AboutText::ALL {
            assert!(text.text().len() < 80_000, "{:?}", text);
        }
    }

    /// Every library the program is built from is in the list. When this fails, run
    /// `python3 tools/gen-notices.py` and commit the result. (Cargo.lock also names libraries of
    /// features that are off, such as the GPU page renderer, which are not shipped and not listed.)
    #[test]
    fn the_library_list_covers_what_is_built() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = std::process::Command::new(cargo)
            .args([
                "tree",
                "--workspace",
                "--locked",
                "--offline",
                "-e",
                "normal,build",
                "--prefix",
                "none",
                "--format",
                "{p}",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo tree runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let list = AboutText::Libraries.text();
        let mut missing = std::collections::BTreeSet::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut words = line.split_whitespace();
            let (Some(name), Some(version)) = (words.next(), words.next()) else {
                continue;
            };
            // Libertum's own and path-patched crates are shown with their directory.
            if line.contains("(/") || line.contains("(\\") {
                continue;
            }
            let version = version.trim_start_matches('v');
            if !list.contains(&format!("\n{name} {version} - ")) {
                missing.insert(format!("{name} {version}"));
            }
        }
        assert!(
            missing.is_empty(),
            "run tools/gen-notices.py; not in the list: {missing:?}"
        );
    }
}
