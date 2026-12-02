//! A sheet a tab exports ([`super::export::Sheet`]) drawn into pixels, with the App's embedded
//! fonts ([`crate::fonts`]), so Chinese names show on any machine and the export looks like the tab.
//!
//! The drawing is in the sheet's colours, those of the window ([`super::export::Palette`]): the
//! title in bold, the line under it and the notes in small type, then each table with its headers
//! bold and centred on a band, its rows striped like the tab's, the tinted columns (the plan's risk
//! columns) under a pale red, and the group titles (`风控`, `目标`) in a row above the headers.
//! Numbers and codes are in Noto Sans Mono
//! and the rest in Noto Sans SC, each falling back to the other for a character it lacks, as in the
//! window. A column is as wide as its widest cell or header.
//!
//! - [`render_png`] draws the whole sheet as one image, at 2 pixels per point, 1 when that would pass
//!   [`MAX_PIXELS_2X`], and refuses one past [`MAX_PIXELS`] ([`RenderError::TooLarge`]).
//! - [`render_pages`] draws it onto A4 landscape pages ([`PAGE_W`] × [`PAGE_H`] points with
//!   [`PAGE_MARGIN`]): a sheet wider than the page is scaled down to its width, and rows that do not
//!   fit go on to the next page under the table's headers (and group titles) again. A table's
//!   headers never stay at the bottom of a page without a row.

use std::collections::HashMap;
use std::fmt;

use ab_glyph::{point, Font, FontRef, GlyphId, PxScale};

use super::export::{Align, Rgb, Section, Sheet, XCell};
use crate::fonts::{MONO_BYTES, SANS_SC_BYTES};

/// Size of the tables' text, in points.
pub const BODY_PT: f32 = 13.0;
/// Size of the title.
const TITLE_PT: f32 = 18.0;
/// Size of the line under the title and of the notes.
const SMALL_PT: f32 = 11.0;
/// Room left and right of a cell's text.
pub const PAD_X: f32 = 8.0;
/// Height of a row.
pub const ROW_H: f32 = 22.0;
/// Height of the row of headers.
pub const HEADER_H: f32 = 24.0;
/// Height of the title's line.
const TITLE_H: f32 = 28.0;
/// Height of the line under the title and of a note.
const LINE_H: f32 = 18.0;
/// Room between the notes and the tables, and between two tables.
const GAP: f32 = 10.0;
/// Room around the whole sheet in a PNG.
pub const MARGIN: f32 = 16.0;

/// A4 landscape, in points.
pub const PAGE_W: f32 = 842.0;
pub const PAGE_H: f32 = 595.0;
/// Room around the drawing on a page; the page number sits in the bottom one.
pub const PAGE_MARGIN: f32 = 28.0;

/// Pixels per point of a PNG.
const PNG_SCALE: f32 = 2.0;
/// The most pixels a PNG is drawn with at [`PNG_SCALE`]; a larger one is drawn at 1 pixel per point.
pub const MAX_PIXELS_2X: f64 = 40e6;
/// The most pixels of a PNG at all.
pub const MAX_PIXELS: f64 = 120e6;

/// Why a sheet could not be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// An embedded font could not be read
    Font(String),
    /// The image would be this many pixels wide and high, more than [`MAX_PIXELS`]
    TooLarge { width: usize, height: usize },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::Font(e) => write!(f, "the embedded font cannot be read: {e}"),
            RenderError::TooLarge { width, height } => write!(f, "{width}x{height} pixels is too large for one image"),
        }
    }
}

/// An opaque RGBA image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width and height in pixels
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

impl Image {
    /// The colour of the pixel at (`x`, `y`).
    #[cfg(test)]
    pub fn pixel(&self, x: usize, y: usize) -> Rgb {
        let i = (y * self.size[0] + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }
}

/// One page of a PDF: its drawing and the size it is placed at, in points, from the top left of
/// the page's margin.
#[derive(Debug, Clone, PartialEq)]
pub struct PageImage {
    pub image: Image,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// One of the two embedded fonts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Which {
    Sans,
    Mono,
}

/// A font with what its sizes are worked out from.
struct Face {
    font: FontRef<'static>,
    units_per_em: f32,
}

impl Face {
    fn of(bytes: &'static [u8]) -> Result<Self, RenderError> {
        let font = FontRef::try_from_slice(bytes).map_err(|e| RenderError::Font(e.to_string()))?;
        let units_per_em = font.units_per_em().unwrap_or(1000.0);
        Ok(Self { font, units_per_em })
    }

    /// The scale ab_glyph draws a font of `em_px` pixels to the em with.
    fn scale(&self, em_px: f32) -> PxScale {
        PxScale::from(em_px * self.font.height_unscaled() / self.units_per_em)
    }

    /// How far glyph `id` moves the pen at `em_px` pixels to the em.
    fn advance(&self, id: GlyphId, em_px: f32) -> f32 {
        self.font.h_advance_unscaled(id) * em_px / self.units_per_em
    }
}

/// The embedded fonts.
struct Faces {
    sans: Face,
    mono: Face,
}

impl Faces {
    fn embedded() -> Result<Self, RenderError> {
        Ok(Self {
            sans: Face::of(SANS_SC_BYTES)?,
            mono: Face::of(MONO_BYTES)?,
        })
    }

    fn get(&self, which: Which) -> &Face {
        match which {
            Which::Sans => &self.sans,
            Which::Mono => &self.mono,
        }
    }

    /// The glyphs of `text`, each from the font it is drawn in: the monospace one first for `mono`,
    /// the other first otherwise, the other one for a character the first lacks.
    fn glyphs<'t>(&'t self, text: &'t str, mono: bool) -> impl Iterator<Item = (Which, GlyphId)> + 't {
        let (first, second) = if mono {
            (Which::Mono, Which::Sans)
        } else {
            (Which::Sans, Which::Mono)
        };
        text.chars().filter(|c| !c.is_control()).map(move |c| {
            let id = self.get(first).font.glyph_id(c);
            if id.0 != 0 {
                return (first, id);
            }
            let other = self.get(second).font.glyph_id(c);
            if other.0 != 0 {
                (second, other)
            } else {
                (first, id)
            }
        })
    }

    /// The width of `text` at `size` points, in points.
    fn width(&self, text: &str, mono: bool, size: f32) -> f32 {
        self.glyphs(text, mono)
            .map(|(w, id)| self.get(w).advance(id, size))
            .sum()
    }

    /// Where the baseline of a line of `size` points goes in a box `box_h` points high: the text of
    /// Noto Sans SC, ascent to descent, centred in it.
    fn baseline(&self, top: f32, box_h: f32, size: f32) -> f32 {
        let f = &self.sans;
        let ascent = f.font.ascent_unscaled() * size / f.units_per_em;
        let descent = f.font.descent_unscaled() * size / f.units_per_em;
        top + (box_h - (ascent - descent)) / 2.0 + ascent
    }
}

/// A glyph's coverage, drawn with its origin at (0, 0).
struct Bitmap {
    left: i64,
    top: i64,
    width: usize,
    height: usize,
    coverage: Vec<u8>,
}

/// The glyphs drawn so far, by font, glyph and size.
#[derive(Default)]
struct GlyphCache {
    glyphs: HashMap<(Which, u16, u32), Option<Bitmap>>,
}

impl GlyphCache {
    fn bitmap(&mut self, faces: &Faces, which: Which, id: GlyphId, em_px: f32) -> Option<&Bitmap> {
        let key = (which, id.0, (em_px * 8.0).round() as u32);
        self.glyphs
            .entry(key)
            .or_insert_with(|| {
                let face = faces.get(which);
                let outlined = face
                    .font
                    .outline_glyph(id.with_scale_and_position(face.scale(em_px), point(0.0, 0.0)))?;
                let bounds = outlined.px_bounds();
                let (width, height) = (bounds.width() as usize, bounds.height() as usize);
                let mut coverage = vec![0u8; width * height];
                outlined.draw(|x, y, c| {
                    if let Some(px) = coverage.get_mut(y as usize * width + x as usize) {
                        *px = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                Some(Bitmap {
                    left: bounds.min.x as i64,
                    top: bounds.min.y as i64,
                    width,
                    height,
                    coverage,
                })
            })
            .as_ref()
    }
}

/// Pixels being drawn, `scale` of them per point.
struct Canvas {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    scale: f32,
}

impl Canvas {
    /// A canvas filled with `background`.
    fn new(width: usize, height: usize, scale: f32, background: Rgb) -> Self {
        let rgba = [background[0], background[1], background[2], 255].repeat(width * height);
        Self {
            width,
            height,
            rgba,
            scale,
        }
    }

    /// Mixes `alpha` of `color` into the pixel at (`x`, `y`).
    fn blend(&mut self, x: i64, y: i64, color: Rgb, alpha: f32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height || alpha <= 0.0 {
            return;
        }
        let i = (y * self.width + x) * 4;
        for (k, c) in color.iter().enumerate() {
            let d = f32::from(self.rgba[i + k]);
            self.rgba[i + k] = (d + (f32::from(*c) - d) * alpha.min(1.0)).round() as u8;
        }
    }

    /// Covers the rectangle from (`x0`, `y0`) to (`x1`, `y1`), in points, with `alpha` of `color`.
    fn fill(&mut self, (x0, y0): (f32, f32), (x1, y1): (f32, f32), color: Rgb, alpha: f32) {
        let scale = self.scale;
        let px = |v: f32| (v * scale).round() as i64;
        let (xs, ys) = (px(x0)..px(x1), px(y0)..px(y1));
        for y in ys {
            for x in xs.clone() {
                self.blend(x, y, color, alpha);
            }
        }
    }

    /// Draws `text` from `x` with its baseline at `baseline` (points), `size` points high, in
    /// `color`; `bold` draws it twice, a pixel or so apart.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        faces: &Faces,
        cache: &mut GlyphCache,
        (x, baseline): (f32, f32),
        text: &str,
        mono: bool,
        size: f32,
        color: Rgb,
        bold: bool,
    ) {
        let em_px = size * self.scale;
        let mut pen = x * self.scale;
        let y = (baseline * self.scale).round() as i64;
        let offsets: &[i64] = if bold {
            &[0, (em_px * 0.04).round().max(1.0) as i64]
        } else {
            &[0]
        };
        for (which, id) in faces.glyphs(text, mono) {
            if let Some(b) = cache.bitmap(faces, which, id, em_px) {
                let origin = pen.round() as i64;
                for dx in offsets {
                    for row in 0..b.height {
                        for col in 0..b.width {
                            let c = b.coverage[row * b.width + col];
                            if c > 0 {
                                self.blend(
                                    origin + dx + b.left + col as i64,
                                    y + b.top + row as i64,
                                    color,
                                    f32::from(c) / 255.0,
                                );
                            }
                        }
                    }
                }
            }
            pen += faces.get(which).advance(id, em_px);
        }
    }

    fn into_image(self) -> Image {
        Image {
            size: [self.width, self.height],
            rgba: self.rgba,
        }
    }
}

/// One line of the drawing, from the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Title,
    Subtitle,
    Note(usize),
    Gap,
    /// The group titles of a table
    Groups(usize),
    /// The headers of a table
    Header(usize),
    /// Row `.1` of table `.0`
    Row(usize, usize),
}

/// A sheet measured: the widths of its tables' columns and of the whole, in points.
struct Layout<'s> {
    sheet: &'s Sheet,
    faces: Faces,
    columns: Vec<Vec<f32>>,
    width: f32,
}

impl<'s> Layout<'s> {
    fn new(sheet: &'s Sheet) -> Result<Self, RenderError> {
        let faces = Faces::embedded()?;
        let columns: Vec<Vec<f32>> = sheet.sections.iter().map(|s| column_widths(&faces, s)).collect();
        let tables = columns.iter().map(|c| c.iter().sum::<f32>());
        let lines = [
            faces.width(&sheet.title, false, TITLE_PT) + 2.0,
            faces.width(&sheet.subtitle, false, SMALL_PT),
        ]
        .into_iter()
        .chain(sheet.notes.iter().map(|n| faces.width(&n.text, false, SMALL_PT)));
        let width = tables.chain(lines).fold(1.0, f32::max).ceil();
        Ok(Self {
            sheet,
            faces,
            columns,
            width,
        })
    }

    fn height(&self, b: Block) -> f32 {
        match b {
            Block::Title => TITLE_H,
            Block::Subtitle | Block::Note(_) => LINE_H,
            Block::Gap => GAP,
            Block::Groups(_) | Block::Row(..) => ROW_H,
            Block::Header(_) => HEADER_H,
        }
    }

    fn total(&self, blocks: &[Block]) -> f32 {
        blocks.iter().map(|b| self.height(*b)).sum()
    }

    /// Where column `i` of table `s` starts, from the left of the tables.
    fn column_x(&self, s: usize, i: usize) -> f32 {
        self.columns[s][..i].iter().sum()
    }
}

/// The widths of the columns of `s`, in points: its widest cell or header with [`PAD_X`] on both
/// sides. The group titles do not widen a column: they run on over the next ones.
fn column_widths(faces: &Faces, s: &Section) -> Vec<f32> {
    (0..s.headers.len())
        .map(|i| {
            let header = faces.width(&s.headers[i], false, BODY_PT) + 1.0;
            let cells = s
                .rows
                .iter()
                .filter_map(|r| r.get(i))
                .map(|c| faces.width(&c.text, c.mono, BODY_PT));
            cells.fold(header, f32::max).ceil() + 2.0 * PAD_X
        })
        .collect()
}

/// The lines of `sheet`, from the top: the title, the line under it, the notes, and each table
/// with its group titles, headers and rows, a gap before each table.
pub fn blocks(sheet: &Sheet) -> Vec<Block> {
    let mut out = vec![Block::Title];
    if !sheet.subtitle.is_empty() {
        out.push(Block::Subtitle);
    }
    out.extend((0..sheet.notes.len()).map(Block::Note));
    for (s, section) in sheet.sections.iter().enumerate() {
        out.push(Block::Gap);
        if !section.groups.is_empty() {
            out.push(Block::Groups(s));
        }
        out.push(Block::Header(s));
        out.extend((0..section.rows.len()).map(|r| Block::Row(s, r)));
    }
    out
}

/// `blocks` laid out onto pages `room` high, measured by `height`: a page that is full goes on to
/// the next one, which repeats the group titles and headers of a table whose rows go on there and
/// starts without a gap; a table's group titles and headers stay on the page of its first row.
pub fn paginate(
    blocks: &[Block],
    room: f32,
    height: impl Fn(Block) -> f32,
    has_groups: impl Fn(usize) -> bool,
) -> Vec<Vec<Block>> {
    let mut pages: Vec<Vec<Block>> = vec![Vec::new()];
    let mut used = 0.0;
    let mut i = 0;
    while i < blocks.len() {
        // Titles and headers go with the first row after them.
        let end = if matches!(blocks[i], Block::Groups(_) | Block::Header(_)) {
            blocks[i..]
                .iter()
                .position(|b| matches!(b, Block::Row(..)))
                .map_or(i, |p| i + p)
        } else {
            i
        };
        let unit = &blocks[i..=end];
        let h: f32 = unit.iter().map(|b| height(*b)).sum();
        let page = pages.last_mut().expect("a page");
        if used + h > room && !page.is_empty() {
            pages.push(Vec::new());
            used = 0.0;
            if blocks[i] == Block::Gap {
                i += 1;
                continue;
            }
            if let Block::Row(s, _) = blocks[i] {
                let page = pages.last_mut().expect("a page");
                if has_groups(s) {
                    page.push(Block::Groups(s));
                    used += height(Block::Groups(s));
                }
                page.push(Block::Header(s));
                used += height(Block::Header(s));
            }
        }
        pages.last_mut().expect("a page").extend_from_slice(unit);
        used += h;
        i = end + 1;
    }
    pages
}

/// Draws `blocks` of `layout` at `scale` pixels per point with `margin` points around them.
fn draw(layout: &Layout, cache: &mut GlyphCache, blocks: &[Block], scale: f32, margin: f32) -> Image {
    let px = |v: f32| ((v * scale).ceil() as usize).max(1);
    let mut canvas = Canvas::new(
        px(layout.width + 2.0 * margin),
        px(layout.total(blocks) + 2.0 * margin),
        scale,
        layout.sheet.palette.background,
    );
    let mut y = margin;
    for b in blocks {
        draw_block(layout, cache, &mut canvas, *b, (margin, y));
        y += layout.height(*b);
    }
    canvas.into_image()
}

/// Draws block `b` with its top left at `at` (points).
fn draw_block(layout: &Layout, cache: &mut GlyphCache, canvas: &mut Canvas, b: Block, (left, top): (f32, f32)) {
    let (faces, sheet) = (&layout.faces, layout.sheet);
    let p = &sheet.palette;
    let h = layout.height(b);
    let line = |size: f32| faces.baseline(top, h, size);
    match b {
        Block::Title => canvas.text(
            faces,
            cache,
            (left, line(TITLE_PT)),
            &sheet.title,
            false,
            TITLE_PT,
            p.strong,
            true,
        ),
        Block::Subtitle => canvas.text(
            faces,
            cache,
            (left, line(SMALL_PT)),
            &sheet.subtitle,
            false,
            SMALL_PT,
            p.hint,
            false,
        ),
        Block::Note(i) => {
            let note = &sheet.notes[i];
            canvas.text(
                faces,
                cache,
                (left, line(SMALL_PT)),
                &note.text,
                false,
                SMALL_PT,
                note.color.unwrap_or(p.hint),
                false,
            );
        }
        Block::Gap => {}
        Block::Groups(s) | Block::Header(s) | Block::Row(s, _) => {
            let section = &sheet.sections[s];
            let width: f32 = layout.columns[s].iter().sum();
            match b {
                Block::Header(_) => canvas.fill((left, top), (left + width, top + h), p.header_bg, 1.0),
                Block::Row(_, r) if r % 2 == 1 => canvas.fill((left, top), (left + width, top + h), p.stripe, 1.0),
                _ => {}
            }
            for (i, w) in layout.columns[s].iter().enumerate() {
                let x = left + layout.column_x(s, i);
                if section.is_tinted(i) {
                    canvas.fill((x, top), (x + w, top + h), p.tint, f32::from(p.tint_alpha) / 255.0);
                }
                match b {
                    Block::Groups(_) => {
                        if let Some(c) = section.groups.get(i).filter(|c| !c.text.is_empty()) {
                            canvas.text(
                                faces,
                                cache,
                                (x + PAD_X, line(BODY_PT)),
                                &c.text,
                                c.mono,
                                BODY_PT,
                                c.color.unwrap_or(p.strong),
                                true,
                            );
                        }
                    }
                    Block::Header(_) => {
                        let text = &section.headers[i];
                        let tw = faces.width(text, false, BODY_PT) + 1.0;
                        canvas.text(
                            faces,
                            cache,
                            (x + (w - tw) / 2.0, line(BODY_PT)),
                            text,
                            false,
                            BODY_PT,
                            p.strong,
                            true,
                        );
                    }
                    Block::Row(_, r) => {
                        if let Some(c) = section.rows[r].get(i) {
                            cell(faces, cache, canvas, c, (x, *w), line(BODY_PT), p.text);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Draws cell `c` in its column, `x` to `x + w` points, on `baseline`; in `text` without a colour
/// of its own.
fn cell(
    faces: &Faces,
    cache: &mut GlyphCache,
    canvas: &mut Canvas,
    c: &XCell,
    (x, w): (f32, f32),
    baseline: f32,
    text: Rgb,
) {
    let tw = faces.width(&c.text, c.mono, BODY_PT);
    let at = match c.align {
        Align::Left => x + PAD_X,
        Align::Center => x + (w - tw) / 2.0,
        Align::Right => x + w - PAD_X - tw,
    };
    canvas.text(
        faces,
        cache,
        (at, baseline),
        &c.text,
        c.mono,
        BODY_PT,
        c.color.unwrap_or(text),
        false,
    );
}

/// The pixels per point a PNG of `width` × `height` points is drawn at: [`PNG_SCALE`], 1 when that
/// passes [`MAX_PIXELS_2X`]; too large past [`MAX_PIXELS`] at 1.
pub fn png_scale(width: f32, height: f32) -> Result<f32, RenderError> {
    let pixels = |s: f32| f64::from(width * s) * f64::from(height * s);
    if pixels(PNG_SCALE) <= MAX_PIXELS_2X {
        Ok(PNG_SCALE)
    } else if pixels(1.0) <= MAX_PIXELS {
        Ok(1.0)
    } else {
        Err(RenderError::TooLarge {
            width: width.ceil() as usize,
            height: height.ceil() as usize,
        })
    }
}

/// The whole of `sheet` as one image ([`png_scale`]), with [`MARGIN`] around it.
pub fn render_png(sheet: &Sheet) -> Result<Image, RenderError> {
    let layout = Layout::new(sheet)?;
    let blocks = blocks(sheet);
    let scale = png_scale(layout.width + 2.0 * MARGIN, layout.total(&blocks) + 2.0 * MARGIN)?;
    Ok(draw(&layout, &mut GlyphCache::default(), &blocks, scale, MARGIN))
}

/// `sheet` on A4 landscape pages: scaled down to the page's width when wider, the rows flowing on
/// to the next pages ([`paginate`]), each page drawn at 3 pixels per point of the page (at least 1
/// per point of the sheet).
pub fn render_pages(sheet: &Sheet) -> Result<Vec<PageImage>, RenderError> {
    let layout = Layout::new(sheet)?;
    let (room_w, room_h) = (PAGE_W - 2.0 * PAGE_MARGIN, PAGE_H - 2.0 * PAGE_MARGIN);
    let zoom = (room_w / layout.width).min(1.0);
    let scale = (3.0 * zoom).clamp(1.0, 3.0);
    let has_groups = |s: usize| !sheet.sections[s].groups.is_empty();
    let pages = paginate(&blocks(sheet), room_h / zoom, |b| layout.height(b), has_groups);
    let mut cache = GlyphCache::default();
    Ok(pages
        .iter()
        .map(|blocks| {
            let image = draw(&layout, &mut cache, blocks, scale, 0.0);
            let (w, h) = (image.size[0] as f32, image.size[1] as f32);
            PageImage {
                image,
                width_pt: w / scale * zoom,
                height_pt: h / scale * zoom,
            }
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::export::{Note, Palette};

    pub(crate) const RED: Rgb = [200, 30, 30];
    const PAPER: Rgb = Palette::LIGHT.background;
    const HEADER_BG: Rgb = Palette::LIGHT.header_bg;
    const STRIPE_BG: Rgb = Palette::LIGHT.stripe;

    /// The colours of egui's dark window, as the App exports them.
    pub(crate) const DARK: Palette = Palette {
        background: [27, 27, 27],
        text: [140, 140, 140],
        strong: [255, 255, 255],
        hint: [150, 150, 150],
        header_bg: [45, 45, 45],
        stripe: [32, 32, 32],
        // `theme::RISK_BG` as egui keeps it, premultiplied: (220, 70, 60) loses a little.
        tint: [217, 64, 64],
        tint_alpha: 20,
    };

    /// A sheet like the positions tab's: two instruments, a red and a green quantity.
    pub(crate) fn sheet() -> Sheet {
        let rows = vec![
            vec![
                XCell::text("贵州茅台 (600519)").mono(),
                XCell::number("20").color(Some(RED)),
            ],
            vec![
                XCell::text("万  科Ａ (000002)").mono(),
                XCell::number("-3").color(Some([20, 135, 60])),
            ],
        ];
        Sheet {
            title: "持仓".into(),
            subtitle: "账号 A0010000001 · 2026-11-27 10:15:30".into(),
            notes: vec![Note {
                text: "持仓查询超时".into(),
                color: Some(RED),
            }],
            sections: vec![Section::new(vec!["商品".into(), "数量".into()], rows)],
            palette: Palette::LIGHT,
        }
    }

    #[test]
    fn a_sheet_is_drawn_in_the_window_s_dark_colours() {
        let sheet = Sheet {
            palette: DARK,
            ..sheet()
        };
        let img = render_png(&sheet).unwrap();
        let s = PNG_SCALE;
        let px = |x: f32, y: f32| img.pixel((x * s) as usize, (y * s) as usize);
        assert_eq!(
            img.pixel(0, 0),
            DARK.background,
            "the window's background around the sheet"
        );
        let header_top = MARGIN + TITLE_H + LINE_H + LINE_H + GAP;
        let row0 = header_top + HEADER_H;
        assert_eq!(px(MARGIN + 2.0, header_top + 2.0), DARK.header_bg);
        assert_eq!(px(MARGIN + 2.0, row0 + 2.0), DARK.background);
        assert_eq!(px(MARGIN + 2.0, row0 + ROW_H + 2.0), DARK.stripe);
        // The title in the bold text's white, the names in the text's grey: both lighter than the
        // background, the title the lightest.
        let brightest = |(x0, y0): (f32, f32), (x1, y1): (f32, f32)| {
            pixels(&img, s, (x0, y0), (x1, y1)).iter().map(|p| p[0]).max().unwrap()
        };
        assert_eq!(brightest((MARGIN, MARGIN), (MARGIN + 40.0, MARGIN + TITLE_H)), 255);
        let name = brightest((MARGIN + PAD_X, row0), (MARGIN + PAD_X + 50.0, row0 + ROW_H));
        assert!((130..=145).contains(&name), "the names in grey 140: {name}");
        // A colour of its own stays.
        let qty = pixels(&img, s, (MARGIN, row0), (MARGIN + 400.0, row0 + ROW_H));
        assert!(qty.iter().any(|p| is_red(*p)));
    }

    fn is_red([r, g, b]: Rgb) -> bool {
        r > 150 && g < 110 && b < 110
    }

    fn is_dark([r, g, b]: Rgb) -> bool {
        r < 110 && g < 110 && b < 110
    }

    /// The pixels of `img` in the rectangle of points `(x0, y0)`–`(x1, y1)` at `scale`.
    fn pixels(img: &Image, scale: f32, (x0, y0): (f32, f32), (x1, y1): (f32, f32)) -> Vec<Rgb> {
        let px = |v: f32| (v * scale) as usize;
        (px(y0)..px(y1))
            .flat_map(|y| (px(x0)..px(x1)).map(move |x| (x, y)))
            .map(|(x, y)| img.pixel(x, y))
            .collect()
    }

    #[test]
    fn a_sheet_is_drawn_on_white_with_its_headers_on_a_band_and_its_colours() {
        let sheet = sheet();
        let img = render_png(&sheet).unwrap();
        let layout = Layout::new(&sheet).unwrap();
        let s = PNG_SCALE;
        let (w, h) = (
            layout.width + 2.0 * MARGIN,
            layout.total(&blocks(&sheet)) + 2.0 * MARGIN,
        );
        assert_eq!(img.size, [(w * s).ceil() as usize, (h * s).ceil() as usize]);
        assert_eq!(img.rgba.len(), img.size[0] * img.size[1] * 4);
        assert!(img.rgba.chunks(4).all(|p| p[3] == 255), "opaque");
        assert_eq!(img.pixel(0, 0), PAPER);
        // Title, line under it, note, gap; then the headers' band, the first row, the striped second.
        let header_top = MARGIN + TITLE_H + LINE_H + LINE_H + GAP;
        let title = pixels(&img, s, (MARGIN, MARGIN), (MARGIN + 40.0, MARGIN + TITLE_H));
        assert!(title.iter().filter(|p| is_dark(**p)).count() > 50, "the title is drawn");
        let note = pixels(
            &img,
            s,
            (MARGIN, MARGIN + TITLE_H + LINE_H),
            (MARGIN + 60.0, header_top - GAP),
        );
        assert!(note.iter().any(|p| is_red(*p)), "the note in its colour");
        // The band's left edge, before the header's text.
        assert_eq!(
            img.pixel(((MARGIN + 2.0) * s) as usize, ((header_top + 2.0) * s) as usize),
            HEADER_BG
        );
        let row0 = header_top + HEADER_H;
        assert_eq!(
            img.pixel(((MARGIN + 2.0) * s) as usize, ((row0 + 2.0) * s) as usize),
            PAPER
        );
        assert_eq!(
            img.pixel(((MARGIN + 2.0) * s) as usize, ((row0 + ROW_H + 2.0) * s) as usize),
            STRIPE_BG
        );
        // The red quantity right-aligned in its column: its ink ends where the column's room does.
        let first = layout.columns[0][0];
        let qty = (MARGIN + first, row0);
        let red = pixels(&img, s, qty, (qty.0 + layout.columns[0][1], row0 + ROW_H));
        assert!(red.iter().any(|p| is_red(*p)), "the quantity in red");
        let right_edge = (MARGIN + first + layout.columns[0][1] - PAD_X) * s;
        let ink_right = (0..img.size[0])
            .rev()
            .find(|x| is_red(img.pixel(*x, ((row0 + ROW_H / 2.0) * s) as usize)))
            .unwrap() as f32;
        assert!(
            (right_edge - ink_right).abs() <= 3.0 * s,
            "the number ends at {ink_right}, its room at {right_edge}"
        );
        // Chinese names in the monospace column fall back to Noto Sans SC: ink in the name's place.
        let name = pixels(&img, s, (MARGIN + PAD_X, row0), (MARGIN + PAD_X + 50.0, row0 + ROW_H));
        assert!(name.iter().filter(|p| is_dark(**p)).count() > 100);
    }

    #[test]
    fn a_column_is_as_wide_as_its_widest_cell_and_titles_do_not_widen_it() {
        let faces = Faces::embedded().unwrap();
        let mut s = Section::new(
            vec!["数量".into()],
            vec![vec![XCell::number("1")], vec![XCell::number("1,234,567.89")]],
        );
        let wide = column_widths(&faces, &s)[0];
        assert!((wide - (faces.width("1,234,567.89", true, BODY_PT).ceil() + 2.0 * PAD_X)).abs() < 1.0);
        s.rows.truncate(1);
        let narrow = column_widths(&faces, &s)[0];
        assert!(
            (narrow - (faces.width("数量", false, BODY_PT) + 1.0).ceil() - 2.0 * PAD_X).abs() < 1.0,
            "the header is the widest"
        );
        s.groups = vec![XCell::text("一个很长很长很长的组标题")];
        assert_eq!(column_widths(&faces, &s)[0], narrow);
        // Monospace digits are all as wide; CJK falls back to the Chinese font.
        assert_eq!(faces.width("1111", true, BODY_PT), faces.width("8888", true, BODY_PT));
        assert!(faces.width("茅台", true, BODY_PT) > faces.width("ab", true, BODY_PT));
        assert!(faces.glyphs("茅a", true).eq([
            (Which::Sans, faces.sans.font.glyph_id('茅')),
            (Which::Mono, faces.mono.font.glyph_id('a'))
        ]));
    }

    #[test]
    fn the_group_titles_and_the_tinted_columns_are_drawn() {
        let mut sheet = sheet();
        let s = &mut sheet.sections[0];
        s.groups = vec![XCell::text(""), XCell::text("风控").color(Some(RED))];
        s.tinted = vec![false, true];
        let img = render_png(&sheet).unwrap();
        let layout = Layout::new(&sheet).unwrap();
        let k = PNG_SCALE;
        let groups_top = MARGIN + TITLE_H + LINE_H + LINE_H + GAP;
        let x = MARGIN + layout.columns[0][0];
        let title = pixels(&img, k, (x, groups_top), (x + layout.columns[0][1], groups_top + ROW_H));
        assert!(
            title.iter().filter(|p| is_red(**p)).count() > 30,
            "风控 in red over its column"
        );
        // The tint: pale red where nothing is written, under the group row, the headers and the rows.
        let tinted = img.pixel(
            ((x + 1.0) * k) as usize,
            ((groups_top + ROW_H + HEADER_H + 2.0) * k) as usize,
        );
        assert!(
            tinted[0] > tinted[1] && tinted[0] > 240 && tinted != PAPER,
            "{tinted:?}"
        );
        assert_eq!(
            img.pixel(
                ((MARGIN + 1.0) * k) as usize,
                ((groups_top + ROW_H + HEADER_H + 2.0) * k) as usize
            ),
            PAPER,
            "the first column is not tinted"
        );
    }

    #[test]
    fn rows_flow_onto_pages_under_their_headers_again() {
        let rows = |n: usize| (0..n).map(|i| vec![XCell::number(i.to_string())]).collect::<Vec<_>>();
        let mut grouped = Section::new(vec!["n".into()], rows(30));
        grouped.groups = vec![XCell::text("目标")];
        let sheet = Sheet {
            title: "计划".into(),
            subtitle: String::new(),
            notes: vec![],
            sections: vec![Section::new(vec!["汇总".into()], rows(1)), grouped],
            palette: Palette::LIGHT,
        };
        let blocks = blocks(&sheet);
        assert_eq!(
            &blocks[..5],
            [Block::Title, Block::Gap, Block::Header(0), Block::Row(0, 0), Block::Gap]
        );
        let height = |b: Block| match b {
            Block::Title => 30.0,
            _ => 10.0,
        };
        // 30 + 10 + 10 + 10 + 10 = 70 on the first page: the second table's titles, headers and
        // first row (30) do not fit under it.
        let pages = paginate(&blocks, 90.0, height, |s| s == 1);
        assert!(pages.len() >= 4, "{pages:?}");
        for page in &pages {
            assert!(page.iter().map(|b| height(*b)).sum::<f32>() <= 90.0, "{page:?}");
            assert_ne!(page[0], Block::Gap, "no page starts with a gap");
        }
        // The second table's titles and headers start a page with its first row (they did not fit
        // under the first table with a row), and every page after repeats them.
        assert_eq!(&pages[1][..3], [Block::Groups(1), Block::Header(1), Block::Row(1, 0)]);
        for page in &pages[2..] {
            assert_eq!(&page[..2], [Block::Groups(1), Block::Header(1)], "{page:?}");
        }
        let listed: Vec<usize> = pages
            .iter()
            .flatten()
            .filter_map(|b| if let Block::Row(1, r) = b { Some(*r) } else { None })
            .collect();
        assert_eq!(listed, (0..30).collect::<Vec<_>>(), "every row once, in order");
        // A table without group titles repeats only its headers.
        let plain = paginate(&blocks, 90.0, height, |_| false);
        assert_eq!(
            &plain[2][..2],
            [
                Block::Header(1),
                Block::Row(1, plain[1].iter().filter(|b| matches!(b, Block::Row(1, _))).count())
            ]
        );
    }

    #[test]
    fn a_wide_sheet_is_scaled_to_the_page_and_a_huge_png_refused() {
        // 40 columns of long numbers: wider than the page.
        let row: Vec<XCell> = (0..40).map(|_| XCell::number("12,345,678.90")).collect();
        let sheet = Sheet {
            title: "持仓".into(),
            sections: vec![Section::new(vec!["数".into(); 40], vec![row; 3])],
            ..Sheet::default()
        };
        let pages = render_pages(&sheet).unwrap();
        assert_eq!(pages.len(), 1);
        let p = &pages[0];
        assert!(
            (p.width_pt - (PAGE_W - 2.0 * PAGE_MARGIN)).abs() < 1.0,
            "fills the page's width: {}",
            p.width_pt
        );
        assert!(p.height_pt < PAGE_H - 2.0 * PAGE_MARGIN);
        assert!(
            p.image.size[0] as f32 >= 3.0 * p.width_pt - 3.0,
            "at least 3 pixels per point of the page"
        );
        // A narrow one keeps its size: 3 pixels per point.
        let narrow = render_pages(&super::tests::sheet()).unwrap();
        assert!((narrow[0].image.size[0] as f32 / narrow[0].width_pt - 3.0).abs() < 0.1);
        // PNG: 2 pixels per point, 1 for a large one, none past the limit.
        assert_eq!(png_scale(800.0, 2_000.0), Ok(2.0));
        assert_eq!(png_scale(2_000.0, 10_000.0), Ok(1.0));
        assert_eq!(
            png_scale(2_000.0, 100_000.0),
            Err(RenderError::TooLarge {
                width: 2_000,
                height: 100_000
            })
        );
        assert_eq!(
            RenderError::TooLarge { width: 2, height: 3 }.to_string(),
            "2x3 pixels is too large for one image"
        );
    }
}
