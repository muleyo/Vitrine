use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

use anyhow::Result;
use gpui::{AssetSource, Hsla, SharedString, hsla};

/// Name, hue, saturation and lightness.
type Swatch = (&'static str, f32, f32, f32);

pub const ACCENTS: [Swatch; 6] = [
    ("Amber", 0.095, 0.92, 0.66),
    ("Coral", 0.02, 0.86, 0.68),
    ("Rose", 0.93, 0.78, 0.72),
    ("Violet", 0.73, 0.80, 0.76),
    ("Sky", 0.56, 0.85, 0.68),
    ("Mint", 0.45, 0.55, 0.66),
];

pub const TONES: [Swatch; 3] =
    [("Cool", 0.62, 0.22, 0.09), ("Black", 0.0, 0.0, 0.04), ("Warm", 0.07, 0.12, 0.10)];

// Read on every frame from many places, so the choice lives here.
static ACCENT: AtomicUsize = AtomicUsize::new(0);
static TONE: AtomicUsize = AtomicUsize::new(0);

/// Unknown numbers, such as from an edited settings file, fall back to the first choice.
pub fn choose(accent: usize, tone: usize) {
    ACCENT.store(if accent < ACCENTS.len() { accent } else { 0 }, Ordering::Relaxed);
    TONE.store(if tone < TONES.len() { tone } else { 0 }, Ordering::Relaxed);
}

pub fn swatch((_, hue, saturation, lightness): Swatch) -> Hsla {
    hsla(hue, saturation, lightness, 1.0)
}

pub fn sheet(opacity: f32) -> Hsla {
    swatch(TONES[TONE.load(Ordering::Relaxed)]).opacity(opacity)
}

pub fn accent() -> Hsla {
    swatch(ACCENTS[ACCENT.load(Ordering::Relaxed)])
}

pub fn text() -> Hsla {
    hsla(0.1, 0.15, 0.96, 1.0)
}

pub fn muted() -> Hsla {
    hsla(0.6, 0.12, 0.88, 0.68)
}

pub fn faint() -> Hsla {
    hsla(0.6, 0.12, 0.88, 0.42)
}

/// Overlays are white at low alpha so the glass keeps showing through.
pub fn veil(alpha: f32) -> Hsla {
    hsla(0.0, 0.0, 1.0, alpha)
}

/// The font set in Plasma, or the first common one that is installed.
pub fn desktop_font(installed: &[String]) -> String {
    let plasma = dirs::config_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("kdeglobals")).ok())
        .and_then(|globals| plasma_font(&globals));
    choose_font(plasma, installed)
}

fn plasma_font(globals: &str) -> Option<String> {
    let general = globals.split("\n[").find(|s| s.trim_start_matches('[').starts_with("General]"))?;
    let value = general.lines().find_map(|line| line.strip_prefix("font="))?;
    Some(value.split(',').next()?.trim().to_owned())
}

fn choose_font(preferred: Option<String>, installed: &[String]) -> String {
    let common = ["Inter", "Segoe UI", "Noto Sans", "DejaVu Sans"].map(str::to_owned);
    let mut wanted = preferred.into_iter().chain(common);
    wanted.find(|name| installed.contains(name)).unwrap_or_else(|| "Noto Sans".into())
}

/// Drawn at its exact size, scaling a large picture down frays the edges.
pub const APP_ICON: &str = "app-icon";
pub const APP_ICON_LARGE: &str = "app-icon-large";

pub struct Icons;

macro_rules! icon {
    ($body:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        )
    };
}

fn glyph(name: &str) -> Option<&'static str> {
    Some(match name {
        "play" => icon!(r##"<path fill="#000" d="M8 5.5v13l10-6.5z"/>"##),
        "pause" => icon!(r#"<path stroke-width="4" d="M8.5 6.5v11M15.5 6.5v11"/>"#),
        "next" => icon!(r##"<path fill="#000" d="M6 6.5v11l8-5.5z"/><path d="M18 6v12"/>"##),
        "previous" => icon!(r##"<path fill="#000" d="M18 6.5v11L10 12z"/><path d="M6 6v12"/>"##),
        "shuffle" => icon!(r#"<path d="M4 7h3l9 10h4M4 17h3l2.5-2.8M13.5 9.8 16 7h4M18 5l2 2-2 2M18 15l2 2-2 2"/>"#),
        "repeat" => icon!(r#"<path d="M5 12V9a2 2 0 0 1 2-2h11M16 5l2 2-2 2M19 12v3a2 2 0 0 1-2 2H6M8 15l-2 2 2 2"/>"#),
        "repeat-one" => icon!(r#"<path d="M5 12V9a2 2 0 0 1 2-2h11M16 5l2 2-2 2M19 12v3a2 2 0 0 1-2 2H6M8 15l-2 2 2 2M12 10.5v3.5"/>"#),
        "star" => icon!(r#"<path d="m12 4 2.4 5 5.6.7-4.1 3.8 1.1 5.5-5-2.8L7 19l1.1-5.5L4 9.7 9.6 9z"/>"#),
        "star-full" => icon!(r##"<path fill="#000" d="m12 4 2.4 5 5.6.7-4.1 3.8 1.1 5.5-5-2.8L7 19l1.1-5.5L4 9.7 9.6 9z"/>"##),
        "search" => icon!(r#"<circle cx="11" cy="11" r="6"/><path d="m20 20-4.5-4.5"/>"#),
        "close" => icon!(r#"<path d="m7 7 10 10M17 7 7 17"/>"#),
        "minimize" => icon!(r#"<path d="M7 13h10"/>"#),
        "maximize" => icon!(r#"<rect x="7" y="7" width="10" height="10" rx="2"/>"#),
        "back" => icon!(r#"<path d="m14 6-6 6 6 6"/>"#),
        "forward" => icon!(r#"<path d="m10 6 6 6-6 6"/>"#),
        "library" => icon!(r#"<path d="M5.5 5v14M10.5 5v14M15 5.5l4 13.5"/>"#),
        "pin" => icon!(r##"<path fill="#000" d="M9 4h6l-1 6 3 3H7l3-3z"/><path d="M12 13v7"/>"##),
        "bar" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 3 14"><rect width="3" height="14" rx="1.5"/></svg>"##,
        "home" => icon!(r#"<path d="m5 11 7-6 7 6v7a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1z"/>"#),
        "record" => icon!(r#"<circle cx="12" cy="12" r="7.5"/><circle cx="12" cy="12" r="2"/>"#),
        "person" => icon!(r#"<circle cx="12" cy="8.5" r="3.5"/><path d="M5.5 19a6.5 6.5 0 0 1 13 0"/>"#),
        "queue" => icon!(r#"<path d="M5 7h14M5 12h14M5 17h8"/>"#),
        "enqueue" => icon!(r#"<path d="M5 7h14M5 12h8M5 17h6M17 13v6M14 16h6"/>"#),
        "check" => icon!(r#"<path d="m6 12.5 4 4 8-9"/>"#),
        "add" => icon!(r#"<path d="M12 6v12M6 12h12"/>"#),
        "device" => icon!(r#"<rect x="6" y="4" width="12" height="16" rx="2"/><circle cx="12" cy="14" r="2.5"/><path d="M12 8h.01"/>"#),
        // The same speaker in parts, so only what changes has to move.
        "speaker" => icon!(r##"<path fill="#000" d="M5 10v4h3l4 3.5v-11L8 10z"/>"##),
        "waves" => icon!(r#"<path d="M16 9.5a4 4 0 0 1 0 5"/>"#),
        "cross" => icon!(r#"<path d="m15.5 9.5 5 5M20.5 9.5l-5 5"/>"#),
        "volume" => icon!(r##"<path fill="#000" d="M5 10v4h3l4 3.5v-11L8 10z"/><path d="M16 9.5a4 4 0 0 1 0 5"/>"##),
        "sliders" => icon!(r#"<path d="M5 8h8M17 8h2M5 16h2M11 16h8"/><circle cx="15" cy="8" r="2"/><circle cx="9" cy="16" r="2"/>"#),
        _ => return None,
    })
}

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            APP_ICON => return Ok(Some(Cow::Borrowed(include_bytes!("../assets/icons/28.png")))),
            APP_ICON_LARGE => return Ok(Some(Cow::Borrowed(include_bytes!("../assets/icons/56.png")))),
            _ => {}
        }
        Ok(glyph(path).map(|svg| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_colours_fall_back_to_the_first() {
        choose(3, 1);
        assert_eq!((accent(), sheet(1.0)), (swatch(ACCENTS[3]), swatch(TONES[1])));
        choose(99, 99);
        assert_eq!((accent(), sheet(1.0)), (swatch(ACCENTS[0]), swatch(TONES[0])));
    }

    #[test]
    fn plasma_font_comes_from_the_general_section() {
        let globals = "[WM]\nfont=Wrong,9\n\n[General]\nfixed=Mono,10\nfont=SF Pro Display,11,-1\n";
        assert_eq!(plasma_font(globals).as_deref(), Some("SF Pro Display"));
        assert_eq!(plasma_font("[General]\nfixed=Mono,10\n\n[WM]\nfont=Wrong,9\n"), None);
    }

    #[test]
    fn missing_fonts_fall_back_to_an_installed_one() {
        let installed = ["Noto Sans".to_owned(), "SF Pro Display".to_owned()];
        assert_eq!(choose_font(Some("SF Pro Display".into()), &installed), "SF Pro Display");
        assert_eq!(choose_font(Some("Gone".into()), &installed), "Noto Sans");
    }
}
