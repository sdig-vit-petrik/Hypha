//! The Mycelium palette: the colours of every terminal surface the tools draw.

use ratatui::style::Color;

/// Screen background.
pub const BG: Color = Color::Rgb(0x0f, 0x0c, 0x17);
/// Panels, gauge tracks, the tmux status line.
pub const SURFACE: Color = Color::Rgb(0x1a, 0x16, 0x26);
/// Badges, the second status segment.
pub const RAISED: Color = Color::Rgb(0x2a, 0x24, 0x40);
/// Text.
pub const FG: Color = Color::Rgb(0xeb, 0xe6, 0xf7);
/// Labels, borders, idle windows.
pub const MUTED: Color = Color::Rgb(0x7a, 0x73, 0x94);
/// Selection, headers, the main badge.
pub const ACCENT: Color = Color::Rgb(0xb4, 0x8c, 0xff);
/// Keys, rates, secondary figures.
pub const ACCENT2: Color = Color::Rgb(0x5e, 0xc8, 0xff);
/// Running, at rate, playing.
pub const OK: Color = Color::Rgb(0x7c, 0xf5, 0xb4);
/// Slow, paused, filters.
pub const WARN: Color = Color::Rgb(0xff, 0xc4, 0x6b);
/// Stale, dead, failed.
pub const ERR: Color = Color::Rgb(0xff, 0x5c, 0x8a);
/// Text on an [`ACCENT`] or [`OK`] background.
pub const ON_ACCENT: Color = Color::Rgb(0x12, 0x0d, 0x1f);

/// Escape code that resets all terminal attributes.
pub const RESET: &str = "\x1b[0m";

/// `#rrggbb` for a tmux style. Every role is RGB; any other colour gives tmux's `default`.
#[must_use]
pub fn hex(color: Color) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => "default".to_string(),
    }
}

/// Truecolor foreground escape code, bold when `bold`. Every role is RGB; any other
/// colour gives the terminal's default foreground.
#[must_use]
pub fn fg(color: Color, bold: bool) -> String {
    let weight = if bold { "1;" } else { "" };
    match color {
        Color::Rgb(r, g, b) => format!("\x1b[{weight}38;2;{r};{g};{b}m"),
        _ => format!("\x1b[{weight}39m"),
    }
}

/// The nearest colour of the xterm 256-colour palette to an RGB `color`: its 6×6×6 cube or
/// its 24 greys. Its escape code is half the bytes of a truecolor one, which counts over SSH.
/// Any other colour is returned as it is.
#[must_use]
pub fn indexed(color: Color) -> Color {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let Color::Rgb(r, g, b) = color else { return color };
    let nearest_level = |value: u8| {
        (0..6_u8).min_by_key(|&level| CUBE[usize::from(level)].abs_diff(value)).unwrap_or(0)
    };
    let distance = |(x, y, z): (u8, u8, u8)| {
        [(r, x), (g, y), (b, z)]
            .into_iter()
            .map(|(have, want)| u32::from(have.abs_diff(want)).pow(2))
            .sum::<u32>()
    };
    let (cr, cg, cb) = (nearest_level(r), nearest_level(g), nearest_level(b));
    let cube = (CUBE[usize::from(cr)], CUBE[usize::from(cg)], CUBE[usize::from(cb)]);
    let cube_index = 16 + 36 * cr + 6 * cg + cb;
    // Grey `n` (0..24) is 8 + 10n on each channel, palette index 232 + n.
    let mean = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
    let grey_step = u8::try_from(mean.saturating_sub(3) / 10).unwrap_or(23).min(23);
    let grey_level = 8 + 10 * grey_step;
    let grey = (grey_level, grey_level, grey_level);
    if distance(grey) < distance(cube) {
        Color::Indexed(232 + grey_step)
    } else {
        Color::Indexed(cube_index)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACCENT, ACCENT2, BG, ERR, FG, MUTED, OK, ON_ACCENT, RAISED, SURFACE, WARN, fg, hex, indexed,
    };
    use ratatui::style::Color;

    #[test]
    fn maps_rgb_to_the_nearest_of_the_256_colours() {
        assert_eq!(indexed(Color::Rgb(0, 0, 0)), Color::Indexed(16));
        assert_eq!(indexed(Color::Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(indexed(Color::Rgb(95, 135, 175)), Color::Indexed(67));
        assert_eq!(indexed(Color::Rgb(128, 128, 128)), Color::Indexed(244));
        assert_eq!(indexed(Color::Reset), Color::Reset);
        assert_eq!(indexed(Color::Indexed(5)), Color::Indexed(5));
    }

    #[test]
    fn every_role_keeps_a_colour_of_its_own_in_256_colours() {
        let roles = [BG, SURFACE, RAISED, FG, MUTED, ACCENT, ACCENT2, OK, WARN, ERR];
        let mapped: std::collections::BTreeSet<String> =
            roles.iter().map(|role| format!("{:?}", indexed(*role))).collect();
        assert_eq!(mapped.len(), roles.len(), "{mapped:?}");
        // The text on a badge is near-black like the screen, and stands out from the badge.
        for badge in [ACCENT, OK] {
            assert_ne!(indexed(ON_ACCENT), indexed(badge));
        }
    }

    #[test]
    fn derives_tmux_and_escape_formats() {
        assert_eq!(hex(ACCENT), "#b48cff");
        assert_eq!(hex(ON_ACCENT), "#120d1f");
        assert_eq!(fg(ACCENT, true), "\x1b[1;38;2;180;140;255m");
        assert_eq!(fg(ACCENT, false), "\x1b[38;2;180;140;255m");
    }
}
