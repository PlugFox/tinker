//! The raster checker, including per-path budgets and release icon policies.

use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use schemars::JsonSchema;
use serde::Deserialize;
use tinker_core::{
    Check, Command, CommandConfig, ConfigSection, Ctx, Effect, Error, Meta, Report, Scope, Severity,
};

use crate::finding;
use crate::optimize::{self, Visual};
use crate::raster::{self, Raster, Signature};
use crate::store::{self, Icon};

pub(crate) struct ImageCheck;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// Rules matched against workspace-relative paths, with '/' as the separator.
    budgets: Vec<Budget>,
    /// Additional globs for App Store submissions outside an Apple asset catalog.
    app_store_icons: Vec<String>,
    /// Additional globs for Android adaptive icon foreground layers.
    adaptive_foregrounds: Vec<String>,
}

impl ConfigSection for Settings {
    const PATH: &'static [&'static str] = &["image", "check"];
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Budget {
    glob: String,
    max_bytes: Option<u64>,
    max_width: Option<u32>,
    max_height: Option<u32>,
}

impl Command for ImageCheck {
    type Input = Scope;
    type Output = Report;

    const META: Meta = Meta {
        path: Settings::PATH,
        summary: "Check image budgets, metadata, duplicates and store icons",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["image check", "image check assets/icon.png"],
    };

    fn config() -> Option<CommandConfig> {
        Some(CommandConfig::new::<Settings>(&[]))
    }

    fn run(&self, ctx: &Ctx, input: Scope) -> Result<Report, Error> {
        let defaults = Settings::default();
        let settings = ctx.config::<Settings>().unwrap_or(&defaults);
        let budgets = settings
            .budgets
            .iter()
            .map(|budget| Ok((compile(&budget.glob)?, budget)))
            .collect::<Result<Vec<_>, Error>>()?;
        let stores = compile_all(&settings.app_store_icons)?;
        let adaptive = compile_all(&settings.adaptive_foregrounds)?;
        let files = ctx.walk(&input.paths, &[])?;
        let rasters: Vec<_> = files
            .iter()
            .filter(|path| raster::supported(path))
            .collect();
        let icons = store::discover(ctx)?;
        let mut diagnostics = Vec::new();
        let mut previous: Vec<(&PathBuf, Signature)> = Vec::new();
        for path in rasters {
            ctx.execution().check()?;
            let name = ctx.relative(path);
            let kinds = icons.get(path);
            let validate_store = matches_glob(&stores, &name)
                || kinds.is_some_and(|kinds| kinds.contains(&Icon::AppStore));
            let validate_adaptive = matches_glob(&adaptive, &name)
                || kinds.is_some_and(|kinds| kinds.contains(&Icon::Adaptive));
            let result = raster::read_bytes(ctx, path).and_then(|original| {
                let measured = raster::inspect(ctx, &original, |raster| {
                    let mut findings = Vec::new();
                    for (matcher, budget) in &budgets {
                        if matcher.is_match(&name) {
                            findings.extend(budget.check(
                                &name,
                                original.len() as u64,
                                raster.dimensions(),
                            ));
                        }
                    }
                    check_format(&name, &raster, &mut findings);
                    if validate_store {
                        findings.extend(store::app_store(&name, &raster));
                    }
                    if validate_adaptive {
                        findings.extend(store::adaptive_raster(&name, &raster));
                    }
                    (findings, raster.signature(), Visual::capture(&raster))
                })?;
                Ok((original, measured))
            });
            let (original, (findings, signature, visual)) = match result {
                Ok(measured) => measured,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    diagnostics.push(finding(
                        &name,
                        Severity::Error,
                        "image/decode",
                        error.to_string(),
                    ));
                    continue;
                }
            };
            diagnostics.extend(findings);
            diagnostics.extend(optimize::finding_for(ctx, path, original, &visual)?);
            // Mutant (`mutant_image_duplicates_ignored`): never compare perceptual signatures.
            if !cfg!(mutant = "mutant_image_duplicates_ignored")
                && let Some((first, distance)) = previous
                    .iter()
                    .filter(|(other, _)| !crate::flutter::same_variants(path, other))
                    .find_map(|(other, earlier)| {
                        signature
                            .distance(earlier)
                            .map(|distance| (other, distance))
                    })
            {
                diagnostics.push(finding(
                    &name,
                    Severity::Warning,
                    "image/perceptual-duplicate",
                    format!(
                        "looks like {} (perceptual distance {distance})",
                        ctx.relative(first)
                    ),
                ));
            }
            previous.push((path, signature));
        }
        for path in files.iter().filter(|path| is_xml(path)) {
            if icons
                .get(path)
                .is_some_and(|kinds| kinds.contains(&Icon::Adaptive))
                || matches_glob(&adaptive, &ctx.relative(path))
            {
                diagnostics.extend(store::adaptive_vector(ctx, path)?);
            }
        }
        Ok(Report { diagnostics })
    }
}

impl Check for ImageCheck {
    fn input_for(scope: &Scope) -> Scope {
        Scope {
            paths: scope.paths.clone(),
        }
    }
}

impl Budget {
    fn check(
        &self,
        path: &str,
        bytes: u64,
        (width, height): (u32, u32),
    ) -> Vec<tinker_core::Diagnostic> {
        [
            ("bytes", bytes, self.max_bytes),
            ("width", u64::from(width), self.max_width.map(u64::from)),
            ("height", u64::from(height), self.max_height.map(u64::from)),
        ]
        .into_iter()
        .filter_map(|(kind, actual, maximum)| {
            let maximum = maximum?;
            // Mutant (`mutant_image_budget_ignored`): never report matching budget overruns.
            (!cfg!(mutant = "mutant_image_budget_ignored") && actual > maximum).then(|| {
                finding(
                    path,
                    Severity::Error,
                    &format!("image/budget-{kind}"),
                    format!("{kind} {actual} exceeds {maximum} for {}", self.glob),
                )
            })
        })
        .collect()
    }
}

fn check_format(path: &str, raster: &Raster, diagnostics: &mut Vec<tinker_core::Diagnostic>) {
    for (matches, code, message) in [
        (
            raster.photographic_png(),
            "image/photo-png",
            "photographic PNG may be smaller in JPEG or WebP",
        ),
        (
            !cfg!(mutant = "mutant_image_opaque_alpha_ignored") && raster.opaque_alpha(),
            "image/opaque-alpha",
            "every pixel is opaque despite an alpha channel",
        ),
        (
            !cfg!(mutant = "mutant_image_profile_ignored")
                && raster.profile_is_srgb() == Some(false),
            "image/non-srgb",
            "embedded colour profile is not recognised as sRGB",
        ),
        (
            raster.has_gps(),
            "image/exif-gps",
            "EXIF contains location coordinates",
        ),
    ] {
        if matches {
            diagnostics.push(finding(path, Severity::Warning, code, message));
        }
    }
}

fn compile(glob: &str) -> Result<GlobMatcher, Error> {
    GlobBuilder::new(glob)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| Error::Usage(format!("image.check glob {glob:?}: {error}")))
}

fn compile_all(globs: &[String]) -> Result<Vec<GlobMatcher>, Error> {
    globs.iter().map(|glob| compile(glob)).collect()
}

fn matches_glob(globs: &[GlobMatcher], name: &str) -> bool {
    globs.iter().any(|glob| glob.is_match(name))
}

pub(crate) fn is_xml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
}
