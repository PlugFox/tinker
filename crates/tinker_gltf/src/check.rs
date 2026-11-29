//! Native glTF findings, configurable target budgets, and opt-in Khronos validation.

use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tinker_core::{
    Check, Command, CommandConfig, ConfigSection, Ctx, Diagnostic, Effect, Error, Location, Meta,
    Registry, Report, Scope, Severity,
};

use crate::model::Model;

mod geometry;
mod scene;
mod textures;
mod usage;
mod validator;

#[cfg(test)]
mod tests;

pub(crate) fn register(registry: &mut Registry) {
    registry.add_program(&validator::GLTF_VALIDATOR);
    registry.add_check(GltfCheck);
}

struct GltfCheck;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Input {
    /// glTF or GLB files or directories to check, or the workspace when omitted.
    #[arg(value_name = "PATH")]
    #[serde(default)]
    paths: Vec<PathBuf>,
    /// Select a named profile from gltf.check.profiles in tinker.toml.
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// Also run the official Khronos glTF Validator.
    #[arg(long)]
    #[serde(default)]
    validate: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// Default target profile for this workspace and the aggregate check.
    profile: Option<String>,
    /// Target profiles keyed by name.
    profiles: BTreeMap<String, Profile>,
}

impl ConfigSection for Settings {
    const PATH: &'static [&'static str] = &["gltf", "check"];
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Profile {
    /// Maximum vertices in the active scene at its highest level of detail.
    max_vertices: Option<u64>,
    /// Maximum triangles in the active scene at its highest level of detail.
    max_triangles: Option<u64>,
    /// Maximum primitive draws in the active scene at its highest level of detail.
    max_draw_calls: Option<u64>,
    /// Additional active-scene budgets keyed by the zero-based `MSFT_lod` level.
    lods: BTreeMap<String, Budget>,
    /// Maximum width in pixels for any texture source.
    max_texture_width: Option<u32>,
    /// Maximum height in pixels for any texture source.
    max_texture_height: Option<u32>,
    /// Allowed texture container formats, including fallback images.
    texture_formats: Option<Vec<textures::Format>>,
    /// Maximum nonzero skin weights per vertex across all joint sets.
    max_joints_per_vertex: Option<usize>,
    /// Required extensions supported by the target. An empty list allows none.
    supported_required_extensions: Option<Vec<String>>,
    /// Treat a missing tangent attribute on normal-mapped geometry as an error.
    require_tangents: bool,
    /// Require unit scale on each active scene root transform.
    require_unit_root_scale: bool,
    /// Require each active scene root's local +Y to align with glTF world +Y.
    require_y_up: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Budget {
    #[serde(rename = "max_vertices")]
    vertices: Option<u64>,
    #[serde(rename = "max_triangles")]
    triangles: Option<u64>,
    #[serde(rename = "max_draw_calls")]
    draw_calls: Option<u64>,
}

impl Command for GltfCheck {
    type Input = Input;
    type Output = Report;

    const META: Meta = Meta {
        path: Settings::PATH,
        summary: "Check glTF models against target profiles",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[validator::GLTF_VALIDATOR.id],
        version: 1,
        examples: &[
            "gltf check assets",
            "gltf check --profile preview assets/model.glb",
            "gltf check --validate assets/model.gltf",
        ],
    };

    fn config() -> Option<CommandConfig> {
        Some(CommandConfig::new::<Settings>(&[]))
    }

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Report, Error> {
        let defaults = Settings::default();
        let settings = ctx.config::<Settings>().unwrap_or(&defaults);
        let name = input.profile.as_deref().or(settings.profile.as_deref());
        let default_profile = Profile::default();
        let profile = match name {
            Some(name) => settings
                .profiles
                .get(name)
                .ok_or_else(|| Error::Usage(format!("unknown glTF check profile `{name}`")))?,
            None => &default_profile,
        };
        let lods = profile
            .lods
            .iter()
            .map(|(key, budget)| {
                key.parse::<usize>()
                    .ok()
                    .filter(|level| level.to_string() == *key)
                    .map(|level| (level, budget))
                    .ok_or_else(|| {
                        Error::Usage(format!(
                            "glTF check profile `{}` has invalid LOD level `{key}`: use a zero-based integer",
                            name.unwrap_or_default(),
                        ))
                    })
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let files = ctx.walk(&input.paths, &[])?;
        let validator = input
            .validate
            .then(|| ctx.program(validator::GLTF_VALIDATOR.id))
            .transpose()?;
        let mut report = Report::default();
        for path in files.into_iter().filter(|path| {
            path.extension().is_some_and(|extension| {
                extension.eq_ignore_ascii_case("gltf") || extension.eq_ignore_ascii_case("glb")
            })
        }) {
            ctx.execution().check()?;
            let relative = ctx.relative(&path);
            let mut findings = Findings {
                path: &relative,
                diagnostics: &mut report.diagnostics,
            };
            let model = match Model::load(ctx, &path) {
                Ok(model) => Some(model),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    findings.file(Severity::Error, "read-model", error.to_string());
                    None
                }
            };
            if let Some(model) = &model {
                let roots = model.scene_roots(None)?;
                scene::check(ctx, model, &roots, profile, name, &lods, &mut findings)?;
                usage::check(model, &roots, &mut findings);
                geometry::check(ctx, model, profile, &mut findings)?;
                textures::check(ctx, model, profile, &mut findings)?;
                check_required_extensions(model, profile, &mut findings);
            }
            if let Some(validator) = &validator {
                validator::check(ctx, &validator.path, &path, model.as_ref(), &mut findings)?;
            }
        }
        Ok(report)
    }
}

impl Check for GltfCheck {
    fn input_for(scope: &Scope) -> Input {
        Input {
            paths: scope.paths.clone(),
            profile: None,
            validate: false,
        }
    }
}

fn check_required_extensions(model: &Model, profile: &Profile, findings: &mut Findings<'_>) {
    if let Some(supported) = &profile.supported_required_extensions {
        for (index, required) in model.document.extensions_required().enumerate() {
            // Mutant (`mutant_gltf_required_extension_ignored`): accept required features absent from the target.
            if !cfg!(mutant = "mutant_gltf_required_extension_ignored")
                && !supported.iter().any(|name| name == required)
            {
                findings.pointer(
                    format!("/extensionsRequired/{index}"),
                    Severity::Error,
                    "required-extension",
                    format!("target profile does not support required extension {required}"),
                );
            }
        }
    }
}

struct Findings<'a> {
    path: &'a str,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl Findings<'_> {
    fn file(&mut self, severity: Severity, code: &str, message: String) {
        self.add(
            Location::File {
                path: self.path.into(),
                span: None,
            },
            severity,
            code,
            message,
        );
    }

    fn pointer(&mut self, pointer: String, severity: Severity, code: &str, message: String) {
        self.add(
            Location::Pointer {
                path: self.path.into(),
                pointer,
            },
            severity,
            code,
            message,
        );
    }

    fn add(&mut self, location: Location, severity: Severity, code: &str, message: String) {
        self.diagnostics.push(Diagnostic {
            location,
            severity,
            code: format!("gltf/{code}"),
            message,
            fix: None,
            provenance: None,
        });
    }
}

fn values(value: &Value) -> impl ExactSizeIterator<Item = &Value> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter()
}

fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

fn indices(value: &Value) -> impl Iterator<Item = usize> {
    values(value).filter_map(index)
}
