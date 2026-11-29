//! Flutter localization resources and their Dart consumers.

mod arb;
mod check;
mod dart;
mod format;
mod icu;
mod interchange;
mod strings;
mod write;

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use tinker_core::{Ctx, Error, Registry};

/// Register the typed localization commands.
pub fn register(registry: &mut Registry) {
    registry.add_check(check::CheckLocalization);
    registry.add(format::Format);
    registry.add(write::Export);
    registry.add(write::Import);
    registry.add(write::Pseudo);
}

#[derive(Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Project {
    arb_dir: PathBuf,
    template_arb_file: PathBuf,
    output_class: String,
    use_escaping: bool,
    relax_syntax: bool,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            arb_dir: "lib/l10n".into(),
            template_arb_file: "app_en.arb".into(),
            output_class: "AppLocalizations".into(),
            use_escaping: false,
            relax_syntax: false,
        }
    }
}

impl Project {
    fn load(ctx: &Ctx) -> Result<Self, Error> {
        let path = Path::new("l10n.yaml");
        if !ctx
            .root()
            .join(path)
            .try_exists()
            .map_err(|error| Error::Failed(format!("l10n.yaml: {error}")))?
        {
            return Ok(Self::default());
        }
        let settings = text(ctx, path)?;
        let project: Self = if settings.trim().is_empty() {
            Self::default()
        } else {
            serde_saphyr::from_str(&settings)
                .map_err(|error| Error::Usage(format!("l10n.yaml: {error}")))?
        };
        if project
            .arb_dir
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
            || project.template_arb_file.components().count() != 1
            || project.template_arb_file.file_name().is_none()
            || project.output_class.trim().is_empty()
        {
            return Err(Error::Usage(
                "l10n.yaml: expected a workspace-relative arb-dir, template filename and output class".into(),
            ));
        }
        Ok(project)
    }

    fn template(&self) -> PathBuf {
        self.arb_dir.join(&self.template_arb_file)
    }
}

fn text(ctx: &Ctx, path: &Path) -> Result<String, Error> {
    String::from_utf8(ctx.read(path)?)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))
}

#[cfg(test)]
mod tests;
