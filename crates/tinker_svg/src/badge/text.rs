//! Shape and outline text against the embedded font for identical SVG and raster geometry.

use std::fmt::Write as _;

use harfrust::{Buffer, Direction, Font, GlyphId, ShapeOptions, ShaperFont, shape};
use read_fonts::model::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use tinker_core::Error;
use unicode_bidi::BidiInfo;

const FONT: &[u8] = include_bytes!("../../assets/DejaVuSans.ttf");
const FONT_SIZE: f64 = 11.0;
const PADDING: u32 = 12;

pub(super) fn badge(label: &str, value: &str, color: &str) -> Result<(String, u32), Error> {
    let font =
        Font::new(FONT, 0).ok_or_else(|| Error::Failed("invalid embedded badge font".into()))?;
    let shaper = ShaperFont::new(&font);
    let scale = FONT_SIZE / f64::from(font.units_per_em());
    let line = font
        .metrics()
        .hhea_line
        .ok_or_else(|| Error::Failed("missing line metrics in the embedded badge font".into()))?;
    let baseline = f64::midpoint(
        f64::from(super::HEIGHT),
        f64::from(line.ascender.to_f32() + line.descender.to_f32()) * scale,
    );
    let left = Text::new(&font, &shaper, label, scale)?;
    let right = Text::new(&font, &shaper, value, scale)?;
    let lw = left.width;
    let rw = right.width;
    let width = lw + rw;
    let height = super::HEIGHT;
    let title = escape(&format!("{label}: {value}"));
    let label_path = left.path;
    let label_x = left.offset;
    let value_path = right.path;
    let value_x = f64::from(lw) + right.offset;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" role="img" aria-labelledby="title">
  <title id="title">{title}</title>
  <clipPath id="badge"><rect width="{width}" height="{height}" rx="3"/></clipPath>
  <g clip-path="url(#badge)">
    <rect width="{width}" height="{height}" fill="#40464d"/>
    <rect x="{lw}" width="{rw}" height="{height}" fill="{color}"/>
    <g fill="#fff">
      <path transform="translate({label_x:.3} {baseline:.3}) scale({scale:.9} -{scale:.9})" d="{label_path}"/>
      <path transform="translate({value_x:.3} {baseline:.3}) scale({scale:.9} -{scale:.9})" d="{value_path}"/>
    </g>
  </g>
</svg>
"##
    );
    Ok((svg, width))
}

struct Text {
    path: String,
    offset: f64,
    width: u32,
}

impl Text {
    fn new(
        font: &Font,
        shaper: &ShaperFont<'_, '_>,
        string: &str,
        scale: f64,
    ) -> Result<Self, Error> {
        if string.trim().is_empty()
            || string.chars().count() > 240
            || string.chars().any(|ch| {
                ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}')
            })
        {
            return Err(Error::Usage(
                "badge labels and values must be non-empty, single-line text of at most 240 characters".into(),
            ));
        }
        let bidi = BidiInfo::new(string, None);
        let (levels, runs) = bidi.visual_runs(&bidi.paragraphs[0], 0..string.len());
        let mut path = String::new();
        let mut cursor = 0.0;
        let mut x_min = 0.0_f64;
        let mut x_max = 0.0_f64;
        let outlines = font.outline_glyphs();
        let draw_options = DrawOptions::new();
        for run in runs {
            let direction = if levels[run.start].is_rtl() {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            };
            let segment = &string[run];
            let mut buffer = Buffer::new();
            buffer.push_str(segment);
            buffer.set_direction(direction);
            buffer.guess_segment_properties();
            shape(shaper, &mut buffer, ShapeOptions::new())
                .map_err(|error| Error::Failed(format!("could not shape badge text: {error}")))?;
            if !buffer.allocation_successful() {
                return Err(Error::Failed(
                    "badge text exceeded the shaping limits".into(),
                ));
            }
            for (info, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
                if info.glyph_id == 0 {
                    let ch = segment[usize::try_from(info.cluster).unwrap()..]
                        .chars()
                        .next();
                    return Err(Error::Usage(format!(
                        "the embedded badge font cannot render {}",
                        ch.map_or_else(|| "a glyph".into(), |character| format!("{character:?}"))
                    )));
                }
                let glyph = GlyphId::new(info.glyph_id);
                let x = cursor + f64::from(position.x_offset);
                let mut outline = Outline {
                    path: &mut path,
                    x,
                    y: f64::from(position.y_offset),
                };
                if let Some(contour) = outlines.get(glyph) {
                    contour
                        .draw(&draw_options, DrawMemory::Scratch, &mut outline)
                        .map_err(|error| {
                            Error::Failed(format!("could not draw a badge glyph: {error}"))
                        })?;
                    if let Some(bounds) = shaper.glyph_extents(glyph) {
                        let left = x + f64::from(bounds.x_bearing);
                        x_min = x_min.min(left);
                        x_max = x_max.max(left + f64::from(bounds.width));
                    }
                }
                cursor += f64::from(position.x_advance);
            }
        }
        if path.is_empty() {
            return Err(Error::Usage("badge text must have a visible glyph".into()));
        }
        let ink_width = (cursor.max(x_max) - x_min) * scale;
        #[expect(
            clippy::cast_sign_loss,
            clippy::cast_possible_truncation,
            reason = "measured non-negative width is rounded up, and text length is bounded"
        )]
        let width = ink_width.ceil() as u32 + PADDING;
        // Mutant (`mutant_badge_ignores_font_widths`): give every panel the same width.
        let width = if cfg!(mutant = "mutant_badge_ignores_font_widths") {
            64
        } else {
            width
        };
        let offset = (f64::from(width) - ink_width) / 2.0 - x_min * scale;
        Ok(Self {
            path,
            offset,
            width,
        })
    }
}

struct Outline<'a> {
    path: &'a mut String,
    x: f64,
    y: f64,
}

impl Outline<'_> {
    fn draw(&mut self, command: char, points: &[(f32, f32)]) {
        self.path.push(command);
        for (x, y) in points {
            let _ = write!(
                self.path,
                "{:.1} {:.1} ",
                self.x + f64::from(*x),
                self.y + f64::from(*y)
            );
        }
    }
}

impl PathSink for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.draw('M', &[(x, y)]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.draw('L', &[(x, y)]);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.draw('Q', &[(x1, y1), (x, y)]);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.draw('C', &[(x1, y1), (x2, y2), (x, y)]);
    }

    fn close(&mut self) {
        self.path.push('Z');
    }
}

fn escape(text: &str) -> String {
    // Mutant (`mutant_badge_does_not_escape_title`): put literal user text in the SVG title.
    if cfg!(mutant = "mutant_badge_does_not_escape_title") {
        return text.to_owned();
    }
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
