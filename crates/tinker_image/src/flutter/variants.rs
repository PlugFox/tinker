//! Flutter density directory names and exact dimension scaling.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tinker_core::{Ctx, Diagnostic, Error, Severity};

use crate::{finding, raster};

pub(super) type Variants = BTreeMap<PathBuf, BTreeMap<Scale, PathBuf>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Scale {
    numerator: u32,
    denominator: u32,
}

impl Scale {
    const BASE: Self = Self::whole(1);

    const fn whole(numerator: u32) -> Self {
        Self {
            numerator,
            denominator: 1,
        }
    }

    fn parse(name: &str) -> Option<Self> {
        let number = name.strip_suffix('x')?;
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let digits = fraction.trim_end_matches('0');
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(digits.bytes())
                .all(|byte| byte.is_ascii_digit())
            || digits.len() > 6
        {
            return None;
        }
        let denominator = 10u32.pow(u32::try_from(digits.len()).ok()?);
        let whole = whole.parse::<u32>().ok()?;
        let fraction = if digits.is_empty() {
            0
        } else {
            digits.parse().ok()?
        };
        let numerator = whole.checked_mul(denominator)?.checked_add(fraction)?;
        if numerator == 0 {
            return None;
        }
        let (mut left, mut right) = (numerator, denominator);
        while right != 0 {
            (left, right) = (right, left % right);
        }
        Some(Self {
            numerator: numerator / left,
            denominator: denominator / left,
        })
    }
}

impl Ord for Scale {
    fn cmp(&self, other: &Self) -> Ordering {
        (u64::from(self.numerator) * u64::from(other.denominator))
            .cmp(&(u64::from(other.numerator) * u64::from(self.denominator)))
    }
}

impl PartialOrd for Scale {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) fn index<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Variants {
    let mut indexed = Variants::new();
    for path in paths {
        let Some((base, scale)) = variant(path) else {
            continue;
        };
        indexed
            .entry(base)
            .or_default()
            .entry(scale)
            .or_insert_with(|| path.to_owned());
    }
    indexed
}

fn variant(path: &Path) -> Option<(PathBuf, Scale)> {
    let dir = path.parent()?;
    let scale = Scale::parse(dir.file_name()?.to_str()?)?;
    Some((dir.parent()?.join(path.file_name()?), scale))
}

pub(crate) fn same_variants(left: &Path, right: &Path) -> bool {
    let left_base = variant(left);
    let right_base = variant(right);
    match (&left_base, &right_base) {
        (Some((left, _)), Some((right, _))) => left == right,
        (Some((left, _)), None) => left == right,
        (None, Some((right, _))) => left == right,
        _ => false,
    }
}

pub(super) fn check(
    ctx: &Ctx,
    asset: &Path,
    has_base: bool,
    variants: Option<&BTreeMap<Scale, PathBuf>>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), Error> {
    for required in [2, 3] {
        // Mutant (`mutant_flutter_resolution_variant_ignored`): skip checks for missing scales.
        if !cfg!(mutant = "mutant_flutter_resolution_variant_ignored")
            && !variants.is_some_and(|variants| variants.contains_key(&Scale::whole(required)))
        {
            diagnostics.push(finding(
                &ctx.relative(asset),
                Severity::Error,
                "flutter/variant-missing",
                format!("missing {required}.0x resolution variant"),
            ));
        }
    }
    let Some(variants) = variants else {
        return Ok(());
    };
    let Some((first_scale, first_path)) = variants.first_key_value() else {
        return Ok(());
    };
    let explicit_base = variants.get(&Scale::BASE).map(PathBuf::as_path);
    let (scale, reference) = if let Some(path) = explicit_base {
        (Scale::BASE, path)
    } else if has_base {
        (Scale::BASE, asset)
    } else {
        (*first_scale, first_path.as_path())
    };
    let Some(reference_size) = dimensions(ctx, reference, diagnostics)? else {
        return Ok(());
    };
    for (density, path) in variants {
        ctx.execution().check()?;
        if path == reference {
            continue;
        }
        let Some(size) = dimensions(ctx, path, diagnostics)? else {
            continue;
        };
        let expected =
            |size| u128::from(size) * u128::from(density.numerator) * u128::from(scale.denominator);
        let unit = u128::from(density.denominator) * u128::from(scale.numerator);
        // Mutant (`mutant_flutter_resolution_size_ignored`): ignore the dimensions of existing variants.
        if !cfg!(mutant = "mutant_flutter_resolution_size_ignored")
            && (u128::from(size.0) * unit != expected(reference_size.0)
                || u128::from(size.1) * unit != expected(reference_size.1))
        {
            diagnostics.push(finding(
                &ctx.relative(path),
                Severity::Error,
                "flutter/variant-size",
                format!(
                    "{} × {} does not scale exactly from {} ({} × {})",
                    size.0,
                    size.1,
                    ctx.relative(reference),
                    reference_size.0,
                    reference_size.1
                ),
            ));
        }
    }
    Ok(())
}

fn dimensions(
    ctx: &Ctx,
    path: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<(u32, u32)>, Error> {
    let result = raster::read_bytes(ctx, path)
        .and_then(|bytes| raster::inspect(ctx, &bytes, |raster| raster.dimensions()));
    match result {
        Ok(size) => Ok(Some(size)),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(error) => {
            diagnostics.push(finding(
                &ctx.relative(path),
                Severity::Error,
                "flutter/variant-decode",
                error.to_string(),
            ));
            Ok(None)
        }
    }
}
