//! Colour tokens for the Pages-style look, light and dark.
//!
//! Every colour the UI uses comes from [`Tokens`]; view code never writes a hex value. The
//! tokens are `Copy`, so view functions take them by value and style closures capture them.
//! [`app_theme`] also builds an Iced `Theme` from the same colours so the widgets we do not
//! restyle (pick list menus, scrollbars) pick up the accent and the dark background.

use iced::theme::Palette;
use iced::{Color, Theme};

use crate::settings::ThemePreference;

/// Light or dark, after resolving "follow the system".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

impl Scheme {
    /// `system_dark` is `None` when the system theme is unknown (defaults to light).
    pub fn resolve(preference: ThemePreference, system_dark: Option<bool>) -> Self {
        match preference {
            ThemePreference::Light => Self::Light,
            ThemePreference::Dark => Self::Dark,
            ThemePreference::System => {
                if system_dark == Some(true) {
                    Self::Dark
                } else {
                    Self::Light
                }
            }
        }
    }
}

const fn rgb(hex: u32) -> Color {
    Color::from_rgb(
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    )
}

const fn rgba(hex: u32, alpha: f32) -> Color {
    let c = rgb(hex);
    Color { a: alpha, ..c }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub dark: bool,
    /// Toolbar and title bar.
    pub chrome: Color,
    /// Hairline under the toolbar and left of the inspector.
    pub chrome_border: Color,
    /// Area behind the pages.
    pub canvas: Color,
    /// Inspector background (slightly lighter than the chrome).
    pub inspector: Color,
    /// Hairline dividers between inspector sections.
    pub divider: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_disabled: Color,
    /// The highlight colour (selection, active controls, focus). Coral orange, so the neutral
    /// grey chrome stays grey; nothing else in the palette leans warm.
    pub accent: Color,
    /// Text and icons drawn on the accent colour.
    pub on_accent: Color,
    /// Flat button hover and pressed backgrounds.
    pub hover: Color,
    pub pressed: Color,
    /// Popup buttons, text fields.
    pub control: Color,
    pub control_hover: Color,
    pub control_border: Color,
    /// Segmented control track and the raised selected segment.
    pub segment_track: Color,
    pub segment_selected: Color,
    pub menu: Color,
    pub menu_border: Color,
    pub menu_hover: Color,
    pub shadow: Color,
    /// Word-count pill.
    pub pill: Color,
    pub pill_text: Color,
    /// Paper of the template thumbnails (white in both themes, like the pages).
    pub paper: Color,
    /// Thumbnail "text" lines on the paper: body and headings.
    pub paper_ink: Color,
    pub paper_ink_strong: Color,
}

impl Tokens {
    pub const LIGHT: Self = Self {
        dark: false,
        chrome: rgb(0xF6F4F0),
        chrome_border: rgb(0xE2DDD5),
        canvas: rgb(0xEBE7E0),
        inspector: rgb(0xFAF8F5),
        divider: rgb(0xE6E1D9),
        text: rgb(0x1A1917),
        text_secondary: rgb(0x625E56),
        text_disabled: rgb(0xA8A298),
        accent: rgb(0xC94A29),
        on_accent: rgb(0xFFFFFF),
        hover: rgba(0x1A1917, 0.05),
        pressed: rgba(0x1A1917, 0.10),
        control: rgb(0xFFFFFF),
        control_hover: rgb(0xFCFBFA),
        control_border: rgb(0xD9D3C9),
        segment_track: rgb(0xEBE7E0),
        segment_selected: rgb(0xFFFFFF),
        menu: rgb(0xFCFBFA),
        menu_border: rgb(0xDCD6CC),
        menu_hover: rgb(0xC94A29),
        shadow: rgba(0x1A1917, 0.16),
        pill: rgba(0x2A2723, 0.86),
        pill_text: rgb(0xFAF8F5),
        paper: rgb(0xFFFFFF),
        paper_ink: rgb(0xD5CFC6),
        paper_ink_strong: rgb(0x8C857A),
    };

    pub const DARK: Self = Self {
        dark: true,
        chrome: rgb(0x1A1917),
        chrome_border: rgb(0x11100E),
        canvas: rgb(0x121110),
        inspector: rgb(0x21201D),
        divider: rgb(0x32302B),
        text: rgb(0xF2EFEA),
        text_secondary: rgb(0xA39D92),
        text_disabled: rgb(0x645F56),
        accent: rgb(0xE86842),
        on_accent: rgb(0xFFFFFF),
        hover: rgba(0xF2EFEA, 0.07),
        pressed: rgba(0xF2EFEA, 0.13),
        control: rgb(0x2C2A26),
        control_hover: rgb(0x36342F),
        control_border: rgb(0x45413B),
        segment_track: rgb(0x2C2A26),
        segment_selected: rgb(0x4D4841),
        menu: rgb(0x262421),
        menu_border: rgb(0x3D3A34),
        menu_hover: rgb(0xE86842),
        shadow: rgba(0x000000, 0.55),
        // The pill floats over white pages in both themes, so it stays dark here too.
        pill: rgba(0x2A2723, 0.90),
        pill_text: rgb(0xF2EFEA),
        paper: rgb(0xFFFFFF),
        paper_ink: rgb(0xD5CFC6),
        paper_ink_strong: rgb(0x8C857A),
    };

    pub fn of(scheme: Scheme) -> Self {
        match scheme {
            Scheme::Light => Self::LIGHT,
            Scheme::Dark => Self::DARK,
        }
    }
}

/// An Iced theme built from the tokens, for the widgets we do not style by hand.
pub fn app_theme(scheme: Scheme) -> Theme {
    let t = Tokens::of(scheme);
    let (name, success, warning, danger) = match scheme {
        Scheme::Light => (
            "Libertum Light",
            rgb(0x34C759),
            rgb(0xFF9500),
            rgb(0xFF3B30),
        ),
        Scheme::Dark => ("Libertum Dark", rgb(0x30D158), rgb(0xFF9F0A), rgb(0xFF453A)),
    };
    Theme::custom(
        name,
        Palette {
            background: t.inspector,
            text: t.text,
            primary: t.accent,
            success,
            warning,
            danger,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_system_theme_is_light() {
        assert_eq!(
            Scheme::resolve(ThemePreference::System, None),
            Scheme::Light
        );
        assert_eq!(
            Scheme::resolve(ThemePreference::System, Some(true)),
            Scheme::Dark
        );
        assert_eq!(
            Scheme::resolve(ThemePreference::Light, Some(true)),
            Scheme::Light
        );
        assert_eq!(
            Scheme::resolve(ThemePreference::Dark, Some(false)),
            Scheme::Dark
        );
    }

    #[test]
    fn dark_theme_is_dark() {
        assert!(app_theme(Scheme::Dark).extended_palette().is_dark);
        assert!(!app_theme(Scheme::Light).extended_palette().is_dark);
    }

    #[test]
    fn accent_is_coral_orange_in_both_schemes() {
        for t in [Tokens::LIGHT, Tokens::DARK] {
            assert!(t.accent.r > t.accent.g, "the accent leans orange");
            assert!(t.accent.r > t.accent.b, "the accent is not blue");
            assert!(t.accent.b < 0.5, "the accent is warm, not a tinted grey");
        }
    }

    #[test]
    fn inspector_is_lighter_than_chrome_in_both_schemes() {
        for t in [Tokens::LIGHT, Tokens::DARK] {
            assert!(t.inspector.r >= t.chrome.r);
        }
    }
}
