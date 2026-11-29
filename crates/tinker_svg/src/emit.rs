//! Generate Dart drawing operations from usvg's normalized geometry and paint.

use std::fmt::{self, Write as _};

use usvg::tiny_skia_path::{Path, PathSegment, PathStroker, Point};
use usvg::{BaseGradient, Color, FillRule, LineCap, LineJoin, Node, Paint, PaintOrder, Transform};

use crate::convert::{self, Feature, Omission};

#[derive(Debug)]
pub(crate) struct Generated {
    pub(crate) dart: String,
    pub(crate) paths: usize,
    pub(crate) omissions: Vec<Omission>,
}

pub(crate) fn render(
    source: &str,
    class: &str,
    invocation: &str,
    precision: u8,
) -> Result<Generated, String> {
    let (tree, omissions) = convert::parse(source)?;
    let mut emitter = Emitter {
        body: String::new(),
        precision,
        paths: 0,
        next_path: 0,
        gradients: false,
        omissions,
    };
    emitter
        .draw_group(tree.root())
        .map_err(|error| error.to_string())?;
    let width = positive(tree.size().width(), precision);
    let height = positive(tree.size().height(), precision);
    // Mutant (`mutant_svg_view_box_unscaled`): omit the scale from drawing size to canvas size.
    let scale = if cfg!(mutant = "mutant_svg_view_box_unscaled") {
        String::new()
    } else {
        format!("    canvas.scale(size.width / {width}, size.height / {height});\n")
    };
    let typed_data = if emitter.gradients {
        "import 'dart:typed_data';\n"
    } else {
        ""
    };
    let body = emitter.body;
    let dart = format!(
        "// GENERATED CODE - DO NOT MODIFY BY HAND\n\
         // {invocation}\n\
         \n{typed_data}import 'dart:ui' as ui;\n\
         import 'package:flutter/rendering.dart' show CustomPainter;\n\
         \nclass {class} extends CustomPainter {{\n\
         {i}const {class}();\n\
         \n{i}@override\n\
         {i}void paint(ui.Canvas canvas, ui.Size size) {{\n\
         {ii}canvas.save();\n{scale}{body}{ii}canvas.restore();\n\
         {i}}}\n\
         \n{i}@override\n\
         {i}bool shouldRepaint(covariant {class} oldDelegate) => false;\n\
         }}\n",
        i = "  ",
        ii = "    ",
    );
    Ok(Generated {
        dart,
        paths: emitter.paths,
        omissions: emitter.omissions,
    })
}

struct Emitter {
    body: String,
    precision: u8,
    paths: usize,
    next_path: usize,
    gradients: bool,
    omissions: Vec<Omission>,
}

impl Emitter {
    fn draw_group(&mut self, group: &usvg::Group) -> fmt::Result {
        if convert::omit_group(group, &mut self.omissions) {
            return Ok(());
        }
        let opacity = group.opacity().get();
        if let Some(clip) = group.clip_path() {
            self.line("canvas.save();")?;
            let path = self.clip_path(clip, group.abs_transform())?;
            self.line(format_args!("canvas.clipPath({path});"))?;
        }
        if opacity < 1.0 {
            let color = argb(Color::black(), opacity);
            self.line(format_args!(
                "canvas.saveLayer(null, ui.Paint()..color = {color});"
            ))?;
        }

        for child in group.children() {
            match child {
                Node::Group(group) => self.draw_group(group)?,
                Node::Path(path) if path.is_visible() => self.draw_path(path)?,
                Node::Path(_) => {}
                Node::Image(image) => {
                    convert::warn(&mut self.omissions, Feature::Image, "image", image.id());
                }
                Node::Text(text) => {
                    convert::warn(&mut self.omissions, Feature::Text, "text", text.id());
                }
            }
        }
        if opacity < 1.0 {
            self.line("canvas.restore();")?;
        }
        if group.clip_path().is_some() {
            self.line("canvas.restore();")?;
        }
        Ok(())
    }

    fn draw_path(&mut self, path: &usvg::Path) -> fmt::Result {
        if convert::omit_path(path, &mut self.omissions) {
            return Ok(());
        }
        let fill = path.fill();
        let stroke = path.stroke();
        let transform = path.abs_transform();
        let native_stroke_scale = similarity_scale(transform)
            .filter(|_| stroke.is_none_or(|stroke| stroke.linejoin() != LineJoin::MiterClip));
        let geometry = if fill.is_some() || (stroke.is_some() && native_stroke_scale.is_some()) {
            Some(self.geometry(
                path.data(),
                transform,
                fill.map_or(FillRule::NonZero, usvg::Fill::rule),
            )?)
        } else {
            None
        };
        if fill.is_none() && stroke.is_none() {
            return Ok(());
        }
        self.paths += 1;
        if path.paint_order() == PaintOrder::StrokeAndFill
            && let Some(stroke) = stroke
        {
            self.draw_stroke(path, stroke, geometry.as_deref(), native_stroke_scale)?;
        }
        if let (Some(fill), Some(geometry)) = (fill, &geometry) {
            let paint = self.paint(fill.paint(), fill.opacity().get(), transform);
            self.line(format_args!("canvas.drawPath({geometry}, {paint});"))?;
        }
        if path.paint_order() == PaintOrder::FillAndStroke
            && let Some(stroke) = stroke
        {
            self.draw_stroke(path, stroke, geometry.as_deref(), native_stroke_scale)?;
        }
        Ok(())
    }

    fn draw_stroke(
        &mut self,
        path: &usvg::Path,
        stroke: &usvg::Stroke,
        geometry: Option<&str>,
        scale: Option<f32>,
    ) -> fmt::Result {
        let transform = path.abs_transform();
        let paint = self.paint(stroke.paint(), stroke.opacity().get(), transform);
        if let (Some(geometry), Some(scale)) = (geometry, scale) {
            let width = positive(stroke.width().get() * scale, self.precision);
            let limit = positive(stroke.miterlimit().get(), self.precision);
            let cap = match stroke.linecap() {
                LineCap::Butt => "butt",
                LineCap::Round => "round",
                LineCap::Square => "square",
            };
            let join = match stroke.linejoin() {
                LineJoin::Miter | LineJoin::MiterClip => "miter",
                LineJoin::Round => "round",
                LineJoin::Bevel => "bevel",
            };
            self.line(format_args!(
                "canvas.drawPath({geometry}, {paint}\n    \
                 ..style = ui.PaintingStyle.stroke\n    \
                 ..strokeWidth = {width}\n    \
                 ..strokeCap = ui.StrokeCap.{cap}\n    \
                 ..strokeJoin = ui.StrokeJoin.{join}\n    \
                 ..strokeMiterLimit = {limit});"
            ))
        } else {
            // A scalar stroke width cannot reproduce a skew or unequal axis scaling.
            // Outline the stroke before applying its transform.
            let resolution = PathStroker::compute_resolution_scale(&transform);
            if let Some(outline) = path.data().stroke(&stroke.to_tiny_skia(), resolution) {
                let geometry = self.geometry(&outline, transform, FillRule::NonZero)?;
                self.line(format_args!("canvas.drawPath({geometry}, {paint});"))?;
            }
            Ok(())
        }
    }

    fn paint(&mut self, paint: &Paint, opacity: f32, transform: Transform) -> String {
        match paint {
            Paint::Color(color) => format!("ui.Paint()..color = {}", argb(*color, opacity)),
            Paint::LinearGradient(gradient) => {
                let from = self.offset(gradient.x1(), gradient.y1());
                let to = self.offset(gradient.x2(), gradient.y2());
                let stops = self.gradient(gradient, opacity, transform);
                format!("ui.Paint()..shader = ui.Gradient.linear({from}, {to}, {stops})")
            }
            Paint::RadialGradient(gradient) => {
                let center = self.offset(gradient.cx(), gradient.cy());
                let radius = positive(gradient.r().get(), self.precision);
                let stops = self.gradient(gradient, opacity, transform);
                let focal = if (gradient.cx(), gradient.cy()) == (gradient.fx(), gradient.fy())
                    && gradient.fr().get() == 0.0
                {
                    String::new()
                } else {
                    let focal = self.offset(gradient.fx(), gradient.fy());
                    let radius = positive(gradient.fr().get(), self.precision);
                    format!(", {focal}, {radius}")
                };
                format!(
                    "ui.Paint()..shader = ui.Gradient.radial({center}, {radius}, {stops}{focal})"
                )
            }
            Paint::Pattern(_) => unreachable!("patterns are omitted before generating paint"),
        }
    }

    fn gradient(
        &mut self,
        gradient: &BaseGradient,
        opacity: f32,
        path_transform: Transform,
    ) -> String {
        use usvg::SpreadMethod::{Pad, Reflect, Repeat};

        self.gradients = true;
        let transform = path_transform.pre_concat(gradient.transform());
        let colors = gradient
            .stops()
            .iter()
            .map(|stop| argb(stop.color(), stop.opacity().get() * opacity))
            .collect::<Vec<_>>()
            .join(", ");
        let stops = gradient
            .stops()
            .iter()
            .map(|stop| stop.offset().get().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let tile = match gradient.spread_method() {
            Pad => "clamp",
            Reflect => "mirror",
            Repeat => "repeated",
        };
        // Dart accepts the shader's local matrix as a column-major list.
        let Transform {
            sx,
            ky,
            kx,
            sy,
            tx,
            ty,
        } = transform;
        format!(
            "<ui.Color>[{colors}], <double>[{stops}], ui.TileMode.{tile}, \
             Float64List.fromList(<double>[{sx}, {ky}, 0, 0, {kx}, {sy}, 0, 0, 0, 0, 1, 0, {tx}, {ty}, 0, 1])"
        )
    }

    fn offset(&self, x: f32, y: f32) -> String {
        format!(
            "ui.Offset({}, {})",
            rounded(x, self.precision),
            rounded(y, self.precision)
        )
    }

    fn clip_path(
        &mut self,
        clip: &usvg::ClipPath,
        transform: Transform,
    ) -> Result<String, fmt::Error> {
        let local = transform.pre_concat(clip.transform());
        let path = self
            .clip_group(clip.root(), local)?
            .unwrap_or_else(|| "ui.Path()".into());
        if let Some(link) = clip.clip_path() {
            // A linked clip is in the target element's space, independently of the first clip.
            let linked = self.clip_path(link, transform)?;
            self.combine("intersect", &path, &linked)
        } else {
            Ok(path)
        }
    }

    fn clip_group(
        &mut self,
        group: &usvg::Group,
        transform: Transform,
    ) -> Result<Option<String>, fmt::Error> {
        let mut union: Option<String> = None;
        for child in group.children() {
            let path = match child {
                Node::Group(group) => self.clip_group(group, transform)?,
                Node::Path(path) if path.is_visible() => {
                    if let Some(fill) = path.fill() {
                        Some(self.geometry(
                            path.data(),
                            transform.pre_concat(path.abs_transform()),
                            fill.rule(),
                        )?)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(path) = path {
                union = Some(if let Some(previous) = union {
                    self.combine("union", &previous, &path)?
                } else {
                    path
                });
            }
        }
        if let (Some(path), Some(clip)) = (&union, group.clip_path()) {
            let clip = self.clip_path(clip, transform.pre_concat(group.abs_transform()))?;
            union = Some(self.combine("intersect", path, &clip)?);
        }
        Ok(union)
    }

    fn combine(&mut self, operation: &str, left: &str, right: &str) -> Result<String, fmt::Error> {
        let name = self.path_name();
        self.line(format_args!(
            "final {name} = ui.Path.combine(ui.PathOperation.{operation}, {left}, {right});"
        ))?;
        Ok(name)
    }

    fn geometry(
        &mut self,
        path: &Path,
        transform: Transform,
        rule: FillRule,
    ) -> Result<String, fmt::Error> {
        // Mutant (`mutant_svg_transform_ignored`): keep points in their local coordinate space.
        let transform = if cfg!(mutant = "mutant_svg_transform_ignored") {
            Transform::identity()
        } else {
            transform
        };
        let name = self.path_name();
        self.line(format_args!("final {name} = ui.Path()"))?;
        // Mutant (`mutant_svg_even_odd_lost`): retain the default nonzero fill rule.
        if rule == FillRule::EvenOdd && !cfg!(mutant = "mutant_svg_even_odd_lost") {
            self.line("  ..fillType = ui.PathFillType.evenOdd")?;
        }
        for segment in path.segments() {
            let points = |mut point: Point| {
                transform.map_point(&mut point);
                format!(
                    "{}, {}",
                    rounded(point.x, self.precision),
                    rounded(point.y, self.precision)
                )
            };
            match segment {
                PathSegment::MoveTo(p) => self.line(format_args!("  ..moveTo({})", points(p)))?,
                PathSegment::LineTo(p) => self.line(format_args!("  ..lineTo({})", points(p)))?,
                PathSegment::QuadTo(p, q) => self.line(format_args!(
                    "  ..quadraticBezierTo({}, {})",
                    points(p),
                    points(q)
                ))?,
                // Mutant (`mutant_svg_cubic_as_line`): move directly to the cubic's end.
                PathSegment::CubicTo(_, _, r) if cfg!(mutant = "mutant_svg_cubic_as_line") => {
                    self.line(format_args!("  ..lineTo({})", points(r)))?;
                }
                PathSegment::CubicTo(p, q, r) => self.line(format_args!(
                    "  ..cubicTo({}, {}, {})",
                    points(p),
                    points(q),
                    points(r)
                ))?,
                PathSegment::Close => self.line("  ..close()")?,
            }
        }
        // End the last cascade on its own line without reformatting the entire file.
        self.body.pop();
        self.body.push_str(";\n");
        Ok(name)
    }

    fn path_name(&mut self) -> String {
        let name = format!("p{}", self.next_path);
        self.next_path += 1;
        name
    }

    fn line(&mut self, line: impl fmt::Display) -> fmt::Result {
        writeln!(self.body, "    {line}")
    }
}

fn similarity_scale(transform: Transform) -> Option<f32> {
    let Transform { sx, ky, kx, sy, .. } = transform;
    let x = sx.hypot(ky);
    let y = kx.hypot(sy);
    let tolerance = f32::EPSILON * 8.0;
    let parallel = sx * kx + ky * sy;
    (x.is_finite()
        && x > 0.0
        && (x - y).abs() <= x.max(y) * tolerance
        && parallel.abs() <= x * y * tolerance)
        .then_some(x)
}

fn argb(color: Color, opacity: f32) -> String {
    let Color { red, green, blue } = color;
    let alpha = (opacity * 255.0).round();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "usvg supplies normalized opacity"
    )]
    let alpha = alpha as u8;
    format!("const ui.Color(0x{alpha:02X}{red:02X}{green:02X}{blue:02X})")
}

fn positive(value: f32, precision: u8) -> String {
    let number = rounded(value, precision);
    if number == "0" && value > 0.0 {
        value.to_string()
    } else {
        number
    }
}

fn rounded(number: f32, precision: u8) -> String {
    // Mutant (`mutant_svg_precision_ignored`): keep the unrounded decimal.
    if cfg!(mutant = "mutant_svg_precision_ignored") {
        return number.to_string();
    }
    let precision = usize::from(precision);
    let text = format!("{number:.precision$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit(svg: &str) -> String {
        render(svg, "IconPainter", "tinker flutter generate svg2canvas", 2)
            .unwrap()
            .dart
    }

    #[test]
    fn every_segment_becomes_its_dart_call() {
        let dart = emit(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <path d="M1 2 L3 4 Q5 6 7 8 C9 10 11 12 13 14 Z"/>
        </svg>"#,
        );
        let segments: Vec<_> = dart
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with(".."))
            .collect();
        assert_eq!(
            segments,
            [
                "..moveTo(1, 2)",
                "..lineTo(3, 4)",
                "..quadraticBezierTo(5, 6, 7, 8)",
                "..cubicTo(9, 10, 11, 12, 13, 14)",
                "..close();",
            ]
        );
    }

    #[test]
    fn a_nested_transform_is_applied_to_the_points() {
        let dart = emit(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20">
            <g transform="translate(10 0)"><g transform="scale(2)">
                <rect x="2" y="3" width="5" height="4"/>
            </g></g></svg>"#,
        );
        assert!(dart.contains("..moveTo(14, 6)"), "{dart}");
        assert!(dart.contains("..lineTo(24, 14)"), "{dart}");
    }

    #[test]
    fn the_drawing_scales_from_its_size_to_the_canvas() {
        let dart = emit(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 48"/>"#);
        assert!(
            dart.contains("canvas.scale(size.width / 24, size.height / 48);"),
            "{dart}"
        );
    }

    #[test]
    fn the_fill_rule_is_kept() {
        let dart = emit(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24">
            <path fill-rule="evenodd" d="M0 0 H24 V24 H0 Z M3 3 H12 V12 H3 Z"/>
        </svg>"#,
        );
        assert!(
            dart.contains("..fillType = ui.PathFillType.evenOdd"),
            "{dart}"
        );
    }

    #[test]
    fn coordinates_are_rounded_to_the_precision() {
        assert_eq!(rounded(1.23456, 2), "1.23");
        assert_eq!(rounded(1.23456, 0), "1");
        assert_eq!(rounded(-0.001, 2), "0");
        assert_eq!(rounded(10.0, 0), "10");
    }
}
