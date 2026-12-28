//! Pictures made of characters, for terminals without an image protocol.
//!
//! A cell has two colors, so each one takes the block character that splits
//! it closest to the picture (halves, eighths, quadrants). Text that belongs
//! to the picture is written on top as text.

use image::{imageops, DynamicImage, Rgba, RgbaImage, RgbImage};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Style};
use ratatui::Frame;
use ratatui_image::picker::{Capability, Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{FontSize, Resize, StatefulImage};

/// Points looked at in a cell, across and down.
const N: usize = 8;
/// Two colors closer than this (squared distance) are drawn as one.
const SAME: f32 = 12.0;
const LOWER: [&str; N - 1] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇"];
const LEFT: [&str; N - 1] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉"];
/// Upper left, upper right, lower left, lower right.
const QUADRANTS: [&str; 4] = ["▘", "▝", "▖", "▗"];
/// Not in any text: marks the cells that no text covers.
const NO_TEXT: &str = "\0";

/// The colors seen in a cell, by row.
type Points = [[[f32; 3]; N]; N];

/// Text on a picture: where it starts, in cells.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub row: u16,
    pub col: u16,
    pub text: String,
    pub style: Style,
}

/// Whether pictures have to be made of characters.
pub fn needed(picker: &Picker) -> bool {
    picker.protocol_type() == ProtocolType::Halfblocks
}

/// The terminal's background, if it told; else a usual dark one.
pub fn background(picker: Option<&Picker>) -> [u8; 3] {
    let told = picker.and_then(|p| {
        p.capabilities().iter().find_map(|c| match c {
            Capability::Background(r, g, b) => Some([*r, *g, *b]),
            _ => None,
        })
    });
    told.unwrap_or([24, 24, 24])
}

/// An image that takes the room it is given.
pub enum Picture {
    Protocol(Box<StatefulProtocol>),
    Blocks { image: DynamicImage, cell: FontSize, under: [u8; 3], drawn: Option<(Size, Buffer)> },
}

impl Picture {
    pub fn new(picker: &Picker, image: DynamicImage) -> Self {
        if needed(picker) {
            Picture::Blocks { image, cell: picker.font_size(), under: background(Some(picker)), drawn: None }
        } else {
            Picture::Protocol(Box::new(picker.new_resize_protocol(image)))
        }
    }

    /// Small images only grow if `enlarge` is set.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, enlarge: bool) {
        match self {
            Picture::Protocol(state) => {
                let resize = if enlarge { Resize::Scale(None) } else { Resize::Fit(None) };
                f.render_stateful_widget(StatefulImage::default().resize(resize), area, state.as_mut());
            }
            Picture::Blocks { image, cell, under, drawn } => {
                let size = area.as_size();
                if drawn.as_ref().is_none_or(|(s, _)| *s != size) {
                    *drawn = Some((size, encode(image, size, *cell, enlarge, *under, &[])));
                }
                let (_, cells) = drawn.as_ref().expect("just drawn");
                draw(f.buffer_mut(), cells, area, 0, 0);
            }
        }
    }
}

/// Copies `cells` with their corner at column `x` and row `y` of `area`,
/// leaving out what is outside.
pub fn draw(buf: &mut Buffer, cells: &Buffer, area: Rect, x: u16, y: i32) {
    let area = area.intersection(buf.area);
    for row in 0..area.height {
        let Ok(from) = u16::try_from(row as i32 - y) else { continue };
        for col in x..area.width {
            let Some(cell) = cells.cell((col - x, from)) else { break };
            buf[(area.x + col, area.y + row)] = cell.clone();
        }
    }
}

/// The picture as large as fits in `size` with its proportions kept.
/// Transparent parts show `under`.
pub fn encode(image: &DynamicImage, size: Size, cell: FontSize, enlarge: bool, under: [u8; 3], text: &[TextRun]) -> Buffer {
    let (w, h) = (image.width() as f32, image.height() as f32);
    if size.width == 0 || size.height == 0 || w == 0.0 || h == 0.0 {
        return Buffer::empty(Rect::ZERO);
    }
    let (cw, ch) = (cell.width as f32, cell.height as f32);
    let fit = (size.width as f32 * cw / w).min(size.height as f32 * ch / h);
    let scale = if enlarge { fit } else { fit.min(1.0) };
    let points = |px: f32, cell: f32, cells: u16| ((px * scale / cell * N as f32).round() as u32).clamp(1, cells as u32 * N as u32);
    let (pw, ph) = (points(w, cw, size.width), points(h, ch, size.height));
    // Each point is the average of what it covers and no more: sharp edges.
    let seen = imageops::thumbnail(&flatten(image, under), pw, ph);

    let area = Rect::new(0, 0, pw.div_ceil(N as u32) as u16, ph.div_ceil(N as u32) as u16);
    let mut out = Buffer::filled(area, Cell::new(NO_TEXT));
    write_text(&mut out, text);
    for y in 0..area.height {
        for x in 0..area.width {
            let points: Points = std::array::from_fn(|py| {
                std::array::from_fn(|px| {
                    let at = (x as u32 * N as u32 + px as u32, y as u32 * N as u32 + py as u32);
                    seen.get_pixel_checked(at.0, at.1).map_or(under, |p| p.0).map(f32::from)
                })
            });
            let c = &mut out[(x, y)];
            if c.symbol() == NO_TEXT {
                let (symbol, fg, bg) = block(&points);
                c.set_symbol(symbol).set_fg(fg).set_bg(bg);
            } else if c.bg == Color::Reset {
                c.set_bg(main_color(&points));
            }
        }
    }
    out
}

fn flatten(image: &DynamicImage, under: [u8; 3]) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let [r, g, b] = under;
    let mut out = RgbaImage::from_pixel(image.width(), image.height(), Rgba([r, g, b, 255]));
    imageops::overlay(&mut out, &image.to_rgba8(), 0, 0);
    DynamicImage::from(out).to_rgb8()
}

/// Runs that would overlap move to the right instead.
fn write_text(out: &mut Buffer, text: &[TextRun]) {
    let mut runs: Vec<&TextRun> = text.iter().filter(|r| r.row < out.area.height).collect();
    runs.sort_by_key(|r| (r.row, r.col));
    let mut end = (0, 0);
    for r in runs {
        let col = if end.0 == r.row { r.col.max(end.1) } else { r.col };
        if col < out.area.width {
            end = (r.row, out.set_stringn(col, r.row, &r.text, (out.area.width - col) as usize, r.style).0);
        }
    }
}

fn sum(points: &[[f32; 3]]) -> [f32; 3] {
    points.iter().fold([0.0; 3], |s, p| std::array::from_fn(|i| s[i] + p[i]))
}

fn rgb(sum: [f32; 3], points: usize) -> Color {
    let [r, g, b] = sum.map(|c| (c / points as f32).round() as u8);
    Color::Rgb(r, g, b)
}

/// The color most of the cell has: text on a button that covers a part of the
/// cell is on the button's color, not on a mix. In a photo it is about the average.
fn main_color(points: &Points) -> Color {
    let [r, g, b] = std::array::from_fn(|i| {
        let mut channel: Vec<f32> = points.as_flattened().iter().map(|p| p[i]).collect();
        channel.sort_by(f32::total_cmp);
        channel[N * N / 2] as u8
    });
    Color::Rgb(r, g, b)
}

/// The character, its color and its background that look most like the cell.
fn block(points: &Points) -> (&'static str, Color, Color) {
    const ALL: usize = N * N;
    let all = sum(points.as_flattened());
    let add = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| a[i] + b[i]) };
    // What each character covers: its color sum and how many points.
    let mut covers = Vec::with_capacity(2 * N + 3);
    let (mut low, mut left) = ([0.0; 3], [0.0; 3]);
    for n in 0..N - 1 {
        low = add(low, sum(&points[N - 1 - n]));
        left = add(left, sum(&points.map(|row| row[n])));
        covers.push((LOWER[n], low, (n + 1) * N));
        covers.push((LEFT[n], left, (n + 1) * N));
    }
    let quadrants: [[f32; 3]; 4] = std::array::from_fn(|q| {
        let (x, y) = (q % 2 * N / 2, q / 2 * N / 2);
        points[y..y + N / 2].iter().fold([0.0; 3], |s, row| add(s, sum(&row[x..x + N / 2])))
    });
    covers.extend(QUADRANTS.iter().zip(quadrants).map(|(s, q)| (*s, q, ALL / 4)));
    covers.push(("▚", add(quadrants[0], quadrants[3]), ALL / 2));

    // The error left is smallest where the two sides differ most, weighted
    // by their sizes.
    let (mut best, mut most) = ((" ", all, ALL), 0.0);
    for c in covers {
        let (inside, outside) = (c.2 as f32, (ALL - c.2) as f32);
        let apart: f32 = (0..3).map(|i| (c.1[i] / inside - (all[i] - c.1[i]) / outside).powi(2)).sum();
        let gain = apart * inside * outside;
        if apart > SAME && gain > most {
            (best, most) = (c, gain);
        }
    }
    let (symbol, fg, n) = best;
    if n == ALL {
        return (symbol, rgb(all, ALL), rgb(all, ALL));
    }
    (symbol, rgb(fg, n), rgb(std::array::from_fn(|i| all[i] - fg[i]), ALL - n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    const RED: [u8; 3] = [200, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 200];
    const CELL: FontSize = FontSize::new(8, 16);

    fn color([r, g, b]: [u8; 3]) -> Color {
        Color::Rgb(r, g, b)
    }

    /// An image red where `red` says so, else blue.
    fn picture(w: u32, h: u32, red: impl Fn(u32, u32) -> bool) -> DynamicImage {
        RgbImage::from_fn(w, h, |x, y| Rgb(if red(x, y) { RED } else { BLUE })).into()
    }

    fn one_cell(red: impl Fn(u32, u32) -> bool) -> (String, Color, Color) {
        let out = encode(&picture(8, 16, red), Size::new(1, 1), CELL, false, [0; 3], &[]);
        assert_eq!(out.area, Rect::new(0, 0, 1, 1));
        let c = &out[(0, 0)];
        (c.symbol().into(), c.fg, c.bg)
    }

    #[test]
    fn takes_the_character_that_fits() {
        let (red, blue) = (color(RED), color(BLUE));
        assert_eq!(one_cell(|_, y| y >= 14), ("▁".into(), red, blue));
        assert_eq!(one_cell(|x, _| x < 3), ("▍".into(), red, blue));
        assert_eq!(one_cell(|x, y| x >= 4 && y < 8), ("▝".into(), red, blue));
        assert_eq!(one_cell(|x, y| !(x >= 4 && y < 8)), ("▝".into(), blue, red), "three quarters: the other way round");
        assert_eq!(one_cell(|x, y| (x < 4) == (y < 8)), ("▚".into(), red, blue));
        assert_eq!(one_cell(|_, _| true), (" ".into(), red, red), "one color");
    }

    #[test]
    fn keeps_proportions_and_grows_only_if_asked() {
        let square = picture(16, 16, |_, _| true);
        let area = |w, h, enlarge| encode(&square, Size::new(w, h), CELL, enlarge, [0; 3], &[]).area.as_size();
        assert_eq!(area(20, 5, false), Size::new(2, 1));
        assert_eq!(area(20, 5, true), Size::new(10, 5));
        assert_eq!(area(1, 5, false), Size::new(1, 1));
        assert_eq!(area(0, 5, true), Size::new(0, 0), "no room");
    }

    #[test]
    fn transparent_parts_show_the_terminal() {
        let image = RgbaImage::from_fn(8, 16, |_, y| if y < 8 { Rgba([255, 255, 255, 0]) } else { Rgba([200, 0, 0, 255]) });
        let out = encode(&image.into(), Size::new(1, 1), CELL, false, [24, 24, 24], &[]);
        assert_eq!((out[(0, 0)].symbol(), out[(0, 0)].fg, out[(0, 0)].bg), ("▄", color(RED), color([24; 3])));
    }

    #[test]
    fn text_covers_the_picture_and_never_itself() {
        let white = Style::new().fg(Color::White);
        let run = |row, col, text: &str| TextRun { row, col, text: text.into(), style: white };
        // Out of order, overlapping, wide, too long, and below the picture.
        let mut text = [run(0, 2, "cd"), run(0, 0, "a b"), run(1, 0, "日本"), run(2, 6, "long"), run(9, 0, "x")];
        text[2].style.bg = Some(Color::Black);
        let out = encode(&picture(64, 48, |x, _| x % 8 < 5), Size::new(8, 3), CELL, false, [0; 3], &text);
        let row = |y| (0..8).map(|x| out[(x, y)].symbol()).collect::<Vec<_>>().concat();
        assert_eq!(row(0), "a bcd▋▋▋");
        assert_eq!(row(1), "日 本 ▋▋▋▋");
        assert_eq!(row(2), "▋▋▋▋▋▋lo");
        assert_eq!((out[(1, 0)].fg, out[(1, 0)].bg), (Color::White, color(RED)), "a space of the text, on the main color");
        assert_eq!(out[(0, 1)].bg, Color::Black, "its own background");
    }

    #[test]
    fn draws_the_part_that_is_inside() {
        let cells = Buffer::with_lines(["ab", "cd", "ef"]);
        let mut buf = Buffer::filled(Rect::new(0, 0, 4, 4), Cell::new("."));
        draw(&mut buf, &cells, Rect::new(1, 1, 3, 2), 1, -1);
        assert_eq!(buf, Buffer::with_lines(["....", "..cd", "..ef", "...."]));
        draw(&mut buf, &cells, Rect::new(1, 1, 3, 3), 2, 2);
        assert_eq!(buf, Buffer::with_lines(["....", "..cd", "..ef", "...a"]));
    }
}
