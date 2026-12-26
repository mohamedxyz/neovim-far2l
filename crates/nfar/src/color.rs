//! Colour fallback for terminals without truecolor.

use ratatui::{buffer::Buffer, style::Color};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Indexed,
    Ansi,
}

impl Depth {
    pub fn detect() -> Self {
        // Windows 10 and later consoles do truecolor but set neither variable.
        if cfg!(windows) && std::env::var_os("TERM").is_none() {
            return Depth::True;
        }
        let var = |name| std::env::var(name).unwrap_or_default();
        Self::from_env(&var("COLORTERM"), &var("TERM"))
    }

    fn from_env(colorterm: &str, term: &str) -> Self {
        if matches!(colorterm, "truecolor" | "24bit") || term.ends_with("-direct") {
            Depth::True
        } else if term.contains("256color") {
            Depth::Indexed
        } else {
            Depth::Ansi
        }
    }

    pub fn apply(self, buf: &mut Buffer) {
        if self == Depth::True {
            return;
        }
        for cell in &mut buf.content {
            cell.fg = self.convert(cell.fg);
            cell.bg = self.convert(cell.bg);
        }
    }

    fn convert(self, color: Color) -> Color {
        let Color::Rgb(r, g, b) = color else { return color };
        match self {
            Depth::True => color,
            Depth::Indexed => Color::Indexed(indexed(r, g, b)),
            Depth::Ansi => Color::Indexed(ansi(r, g, b)),
        }
    }
}

fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let d = |x: u8, y: u8| u32::from(x.abs_diff(y)).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

/// Nearest colour in the 6x6x6 cube or the grey ramp.
fn indexed(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| (0..6u8).min_by_key(|&i| LEVELS[i as usize].abs_diff(v)).unwrap_or(0);
    let (cr, cg, cb) = (near(r), near(g), near(b));
    let level = |i: u8| LEVELS[i as usize];
    let cube = (16 + 36 * cr + 6 * cg + cb, (level(cr), level(cg), level(cb)));
    let mean = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
    let step = (mean.saturating_sub(3) / 10).min(23);
    let grey = (232 + step, (8 + 10 * step, 8 + 10 * step, 8 + 10 * step));
    if distance(grey.1, (r, g, b)) < distance(cube.1, (r, g, b)) { grey.0 } else { cube.0 }
}

fn ansi(r: u8, g: u8, b: u8) -> u8 {
    const COLORS: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    (0..16u8).min_by_key(|&i| distance(COLORS[i as usize], (r, g, b))).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_colours_keep_their_identity() {
        assert_eq!(ansi(0, 0, 0x80), 4);
        assert_eq!(ansi(0, 255, 255), 14);
        assert_eq!(ansi(0, 0x80, 0x80), 6);
        assert_eq!(indexed(0, 0, 0x80), 18);
        assert_eq!(indexed(0xc0, 0xc0, 0xc0), 250);
    }

    #[test]
    fn depth_detection() {
        assert_eq!(Depth::from_env("truecolor", "xterm"), Depth::True);
        assert_eq!(Depth::from_env("", "tmux-256color"), Depth::Indexed);
        assert_eq!(Depth::from_env("", "linux"), Depth::Ansi);
    }
}
