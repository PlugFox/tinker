//! Check coverage at bounded scales, including premultiplied RGB for safe fixes.

use resvg::tiny_skia::{Pixmap, Transform};

use super::geometry::Failure;

pub(super) const MAX_SIDE: u16 = 256;
const SCALES: [u16; 3] = [64, 128, MAX_SIDE];
const MAX_PIXEL_DELTA: u8 = 96;
const MAX_TOTAL_PERCENT: u64 = 4;

pub(super) fn scale(viewport: usvg::Size, side: u16) -> f32 {
    f32::from(side) / viewport.width().max(viewport.height())
}

pub(super) fn appearance(source: &usvg::Tree, svg: &str, color: bool) -> Result<(), Failure> {
    let outlined = usvg::Tree::from_str(svg, &usvg::Options::default())
        .map_err(|error| mismatch(format!("could not rasterize the outline: {error}")))?;
    if source.size() != outlined.size() {
        return Err(mismatch("outlining changed the SVG viewport"));
    }
    for side in SCALES {
        let original = rasterize(source, side)?;
        let output = rasterize(&outlined, side)?;
        compare(&original, &output, color).map_err(|detail| {
            mismatch(format!(
                "outline differs at a {side}-pixel viewport: {detail}"
            ))
        })?;
    }
    Ok(())
}

pub(super) fn rasterize(tree: &usvg::Tree, side: u16) -> Result<Pixmap, Failure> {
    let viewport = tree.size();
    let scale = scale(viewport, side);
    if !scale.is_finite() {
        return Err(mismatch("SVG viewport is too small to verify"));
    }
    let dim = |value: f32| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positive pixel dimension clamped to the requested side"
        )]
        let pixels = (value * scale).ceil().clamp(1.0, f32::from(side)) as u32;
        pixels
    };
    let mut raster = Pixmap::new(dim(viewport.width()), dim(viewport.height()))
        .ok_or_else(|| mismatch("could not allocate a verification raster"))?;
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut raster.as_mut(),
    );
    Ok(raster)
}

fn compare(original: &Pixmap, output: &Pixmap, color: bool) -> Result<(), String> {
    let (mut ink, mut difference, mut peak) = (0, 0, 0);
    for (left, right) in original.pixels().iter().zip(output.pixels()) {
        let alpha = left.alpha().abs_diff(right.alpha());
        let delta = if color {
            alpha
                .max(left.red().abs_diff(right.red()))
                .max(left.green().abs_diff(right.green()))
                .max(left.blue().abs_diff(right.blue()))
        } else {
            alpha
        };
        difference += u64::from(delta);
        ink += u64::from(left.alpha().max(right.alpha()));
        peak = peak.max(delta);
    }
    // Coverage may differ at antialiased edges after removing overlapping paints.
    if peak > MAX_PIXEL_DELTA || difference * 100 > ink * MAX_TOTAL_PERCENT {
        Err(format!(
            "largest channel delta {peak}/255, total delta {difference}/{ink} of ink coverage"
        ))
    } else {
        Ok(())
    }
}

fn mismatch(message: impl Into<String>) -> Failure {
    Failure::new("svg/outline-mismatch", message)
}
