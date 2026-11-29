//! Audit assets against Flutter manifests, local Dart references and image variants.

mod dart;
mod variants;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;
use tinker_core::{
    Access, Check, Command, Ctx, Diagnostic, Effect, Error, Location, Meta, Report, Scope, Severity,
};

use self::variants::Variants;
pub(crate) use self::variants::same_variants;
use crate::finding;
use crate::raster;

pub(crate) struct AssetsCheck;

impl Command for AssetsCheck {
    type Input = Scope;
    type Output = Report;

    const META: Meta = Meta {
        path: &["flutter", "assets", "check"],
        summary: "Check Flutter asset declarations, references and resolution variants",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter assets check", "flutter assets check packages/app"],
    };

    fn run(&self, ctx: &Ctx, input: Scope) -> Result<Report, Error> {
        let selected = input
            .paths
            .iter()
            .map(|path| {
                let location = ctx.resolve(path, Access::Read)?;
                let name = ctx.relative(&location);
                Ok(if name == "." {
                    PathBuf::new()
                } else {
                    PathBuf::from(name)
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let files = ctx.walk(&[], &[])?;
        let projects: BTreeSet<_> = files
            .iter()
            .filter(|path| {
                path.file_name().is_some_and(|name| name == "pubspec.yaml") && !generated(path)
            })
            .filter_map(|path| path.parent().map(Path::to_owned))
            .collect();
        let mut diagnostics = Vec::new();
        for root in &projects {
            ctx.execution().check()?;
            if !selected.is_empty()
                && !selected
                    .iter()
                    .any(|path| path.starts_with(root) || root.starts_with(path))
            {
                continue;
            }
            let manifest = root.join("pubspec.yaml");
            let mut project = Project {
                root,
                manifest,
                selected: &selected,
                declared: BTreeSet::new(),
                used: BTreeSet::new(),
                variants: Variants::new(),
            };
            let parsed = read_text(ctx, &project.manifest, 1024 * 1024).and_then(|text| {
                serde_saphyr::from_str::<Pubspec>(&text)
                    .map_err(|error| Error::Failed(error.to_string()))
            });
            let specification = match parsed {
                Ok(specification) => specification,
                Err(error) => {
                    diagnostics.push(finding(
                        &ctx.relative(&project.manifest),
                        Severity::Error,
                        "flutter/asset-manifest",
                        error.to_string(),
                    ));
                    continue;
                }
            };
            if specification.flutter.is_none() && specification.dependencies.flutter.is_none() {
                continue;
            }
            let owned: Vec<_> = files
                .iter()
                .filter(|path| {
                    path.starts_with(root)
                        && !generated(path)
                        && !path
                            .ancestors()
                            .skip(1)
                            .take_while(|parent| *parent != root)
                            .any(|parent| projects.contains(parent))
                })
                .collect();
            project.variants = variants::index(owned.iter().map(|path| path.as_path()));
            if let Some(flutter) = specification.flutter {
                project.declare(ctx, flutter.assets, &mut diagnostics)?;
            }
            project.references(ctx, &owned, specification.name.as_deref(), &mut diagnostics)?;
            project.check_assets(ctx, &mut diagnostics)?;
        }
        Ok(Report { diagnostics })
    }
}

impl Check for AssetsCheck {
    fn input_for(scope: &Scope) -> Scope {
        Scope {
            paths: scope.paths.clone(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Pubspec {
    name: Option<String>,
    flutter: Option<Flutter>,
    dependencies: Dependencies,
}

#[derive(Deserialize, Default)]
struct Dependencies {
    flutter: Option<IgnoredAny>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Flutter {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Asset {
    Short(String),
    Long { path: String },
}

struct Project<'a> {
    root: &'a Path,
    manifest: PathBuf,
    selected: &'a [PathBuf],
    declared: BTreeSet<PathBuf>,
    used: BTreeSet<PathBuf>,
    variants: Variants,
}

impl Project<'_> {
    fn includes(&self, path: &Path) -> bool {
        self.selected.is_empty()
            || self
                .selected
                .iter()
                .any(|scope| scope == &self.manifest || path.starts_with(scope))
    }

    fn declare(
        &mut self,
        ctx: &Ctx,
        declarations: Vec<Asset>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), Error> {
        for asset in declarations {
            ctx.execution().check()?;
            let raw = match asset {
                Asset::Short(path) | Asset::Long { path } => path,
            };
            let Some(relative) = asset_path(&raw) else {
                diagnostics.push(finding(
                    &ctx.relative(&self.manifest),
                    Severity::Error,
                    "flutter/asset-path",
                    format!("invalid Flutter asset path {raw:?}"),
                ));
                continue;
            };
            if relative.starts_with("packages")
                && existing(ctx, &self.root.join(&relative)).is_none()
            {
                // Package URIs can refer to dependency assets outside the workspace.
                continue;
            }
            let logical = self.root.join(relative);
            // Flutter's slash-terminated directories include immediate files only.
            if raw.ends_with('/') {
                if let Some(directory) = existing(ctx, &logical).filter(|path| path.is_dir()) {
                    let files = fs::read_dir(directory)
                        .map_err(|error| Error::Failed(error.to_string()))?;
                    for entry in files {
                        let entry = entry.map_err(|error| Error::Failed(error.to_string()))?;
                        let path = logical.join(entry.file_name());
                        if is_file(ctx, &path) {
                            self.declared.insert(path);
                        }
                    }
                } else if self.includes(&logical) {
                    diagnostics.push(self.missing(ctx, &logical));
                }
            } else {
                self.declared.insert(logical);
            }
        }
        Ok(())
    }

    fn references(
        &mut self,
        ctx: &Ctx,
        files: &[&PathBuf],
        package: Option<&str>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), Error> {
        for path in files.iter().copied().filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "dart")
        }) {
            ctx.execution().check()?;
            let text = read_text(ctx, path, 4 * 1024 * 1024)?;
            for reference in dart::references(&text)? {
                let mut relative = reference.path.as_str();
                if let Some(rest) = relative.strip_prefix("packages/") {
                    let Some((owner, asset)) = rest.split_once('/') else {
                        continue;
                    };
                    if Some(owner) != package {
                        continue;
                    }
                    relative = asset;
                }
                let Some(relative) = asset_path(relative) else {
                    continue;
                };
                let logical = self.root.join(relative);
                let declared = self.declared.contains(&logical);
                if !declared && !reference.asset_call && !raster::supported(&logical) {
                    continue;
                }
                self.used.insert(logical.clone());
                // Mutant (`mutant_flutter_asset_declarations_ignored`): treat every reference as declared.
                if !declared
                    && !cfg!(mutant = "mutant_flutter_asset_declarations_ignored")
                    && (self.includes(path) || self.includes(&logical))
                {
                    let mut diagnostic = finding(
                        &ctx.relative(path),
                        Severity::Error,
                        "flutter/asset-undeclared",
                        format!(
                            "{} is referenced but not declared in {}",
                            reference.path,
                            ctx.relative(&self.manifest)
                        ),
                    );
                    if let Location::File { span, .. } = &mut diagnostic.location {
                        *span = reference.span;
                    }
                    diagnostics.push(diagnostic);
                }
            }
        }
        Ok(())
    }

    fn check_assets(&self, ctx: &Ctx, diagnostics: &mut Vec<Diagnostic>) -> Result<(), Error> {
        for asset in &self.declared {
            ctx.execution().check()?;
            let variants = self.variants.get(asset);
            if !self.includes(asset)
                && !variants
                    .is_some_and(|variants| variants.values().any(|path| self.includes(path)))
            {
                continue;
            }
            let base = is_file(ctx, asset);
            // Mutant (`mutant_flutter_missing_asset_ignored`): accept assets with no files.
            if !base && variants.is_none() {
                if !cfg!(mutant = "mutant_flutter_missing_asset_ignored") {
                    diagnostics.push(self.missing(ctx, asset));
                }
                continue;
            }
            let path = ctx.relative(asset);
            // Mutant (`mutant_flutter_unused_asset_ignored`): assume every asset is used in code.
            if !cfg!(mutant = "mutant_flutter_unused_asset_ignored") && !self.used.contains(asset) {
                diagnostics.push(finding(
                    &path,
                    Severity::Warning,
                    "flutter/asset-unreferenced",
                    "declared asset has no static Dart reference",
                ));
            }
            if raster::supported(asset) {
                variants::check(ctx, asset, base, variants, diagnostics)?;
            }
        }
        Ok(())
    }

    fn missing(&self, ctx: &Ctx, path: &Path) -> Diagnostic {
        finding(
            &ctx.relative(&self.manifest),
            Severity::Error,
            "flutter/asset-missing",
            format!("no file or resolution variant for {}", ctx.relative(path)),
        )
    }
}

fn asset_path(value: &str) -> Option<PathBuf> {
    if value.contains(['\\', ':']) || value.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(value);
    let clean: PathBuf = path
        .components()
        .map(|component| match component {
            Component::Normal(part) => Some(part),
            Component::CurDir => Some(std::ffi::OsStr::new("")),
            _ => None,
        })
        .collect::<Option<_>>()?;
    (!clean.as_os_str().is_empty()).then_some(clean)
}

fn existing(ctx: &Ctx, path: &Path) -> Option<PathBuf> {
    ctx.resolve(path, Access::Read)
        .ok()
        .filter(|path| path.exists())
}

fn is_file(ctx: &Ctx, path: &Path) -> bool {
    existing(ctx, path).is_some_and(|path| path.is_file())
}

fn generated(path: &Path) -> bool {
    path.components().any(|part| {
        matches!(
            part.as_os_str().to_str(),
            Some(".dart_tool" | ".git" | ".tinker" | "Pods")
        )
    })
}

fn read_text(ctx: &Ctx, path: &Path, limit: u64) -> Result<String, Error> {
    let absolute = ctx.resolve(path, Access::Read)?;
    let metadata = fs::metadata(absolute).map_err(|error| Error::Failed(error.to_string()))?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(Error::Failed(format!(
            "{} exceeds the source input limit",
            ctx.relative(path)
        )));
    }
    let bytes = ctx.read(path)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Failed(format!(
            "{} exceeds the source input limit",
            ctx.relative(path)
        )));
    }
    String::from_utf8(bytes)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))
}
