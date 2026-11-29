//! Typed localization commands that propose file changes.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tinker_core::{Access, Change, Changes, Command, Ctx, Effect, Error, Meta, Render};

use crate::arb::Bundle;
use crate::{Project, check, format, icu, interchange, text};

pub(crate) struct Export;
pub(crate) struct Import;
pub(crate) struct Pseudo;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct ExportInput {
    /// Source ARB. Defaults to Flutter's configured template.
    #[arg(value_name = "ARB")]
    input: Option<PathBuf>,
    /// Translation catalog. Use a .csv, .xlf or .xliff extension.
    #[arg(short = 'o', long, value_name = "CATALOG")]
    output: PathBuf,
    /// Source language if absent from the ARB and its filename.
    #[arg(long)]
    source_locale: Option<String>,
    /// Target language to include in the catalog.
    #[arg(long)]
    locale: Option<String>,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct ImportInput {
    /// CSV or XLIFF translation catalog.
    #[arg(value_name = "CATALOG")]
    input: PathBuf,
    /// Translated ARB to write.
    #[arg(short = 'o', long, value_name = "ARB")]
    output: PathBuf,
    /// Validate the catalog's source messages against this ARB.
    #[arg(long, value_name = "ARB")]
    template: Option<PathBuf>,
    /// Override the catalog's locale.
    #[arg(long)]
    locale: Option<String>,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct PseudoInput {
    /// Source ARB. Defaults to Flutter's configured template.
    #[arg(value_name = "ARB")]
    input: Option<PathBuf>,
    /// Pseudo-localized ARB to write.
    #[arg(short = 'o', long, value_name = "ARB")]
    output: PathBuf,
    /// Pseudo-locale identifier. Defaults to `en_XA`.
    #[arg(long)]
    locale: Option<String>,
}

#[derive(Debug, Default, JsonSchema, Serialize)]
pub(crate) struct Output {
    changes: Changes,
}

impl Output {
    pub(crate) fn new(changes: Vec<Change>) -> Self {
        Self {
            changes: Changes(changes),
        }
    }
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{} file change(s)", self.changes.0.len())
    }

    fn changes(&self) -> Option<&Changes> {
        Some(&self.changes)
    }
}

impl Command for Export {
    type Input = ExportInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["flutter", "l10n", "export"],
        summary: "Export Flutter ARB messages for translators",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter l10n export -o messages.xlf --locale fr"],
    };

    fn run(&self, ctx: &Ctx, input: ExportInput) -> Result<Output, Error> {
        let project = Project::load(ctx)?;
        let source = input.input.unwrap_or_else(|| project.template());
        let bundle = read_arb(ctx, &source)?;
        let catalogue_kind = Kind::of(&input.output)?;
        let original_locale = input
            .source_locale
            .or_else(|| {
                bundle
                    .entries
                    .get("@@locale")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| filename_locale(&source))
            .ok_or_else(|| {
                Error::Usage("specify the source language with --source-locale".into())
            })?;
        let source_locale = locale(&original_locale)?;
        let target_locale = input.locale.as_deref().map(locale).transpose()?;
        let catalog = interchange::export(&bundle, source_locale, target_locale);
        let bytes = match catalogue_kind {
            Kind::Csv => interchange::write_csv(&catalog)?,
            Kind::Xliff => interchange::write_xliff(&catalog)?,
        };
        output(ctx, &input.output, &[&source], bytes)
    }
}

impl Command for Import {
    type Input = ImportInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["flutter", "l10n", "import"],
        summary: "Validate and import translated messages into Flutter ARB",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter l10n import messages.xlf -o lib/l10n/app_fr.arb"],
    };

    fn run(&self, ctx: &Ctx, input: ImportInput) -> Result<Output, Error> {
        arb_output(&input.output)?;
        let project = Project::load(ctx)?;
        let encoded = text(ctx, &input.input)?;
        let catalog = match Kind::of(&input.input)? {
            Kind::Csv => interchange::read_csv(&encoded)?,
            Kind::Xliff => interchange::read_xliff(&encoded)?,
        };
        let locale_id = input
            .locale
            .or_else(|| catalog.target_locale.clone())
            .or_else(|| filename_locale(&input.output))
            .or_else(|| (!catalog.source_locale.is_empty()).then(|| catalog.source_locale.clone()))
            .ok_or_else(|| Error::Usage("specify the output language with --locale".into()))?;
        let template = input
            .template
            .as_deref()
            .map(|path| read_arb(ctx, path))
            .transpose()?;
        let bundle = interchange::import(
            &catalog,
            locale(&locale_id)?,
            check::syntax(&project),
            template.as_ref(),
        )?;
        let mut reads = vec![input.input.as_path()];
        reads.extend(input.template.as_deref());
        output(ctx, &input.output, &reads, format::generated(&bundle))
    }
}

impl Command for Pseudo {
    type Input = PseudoInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["flutter", "l10n", "pseudo"],
        summary: "Generate an accented and lengthened Flutter pseudo-locale",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter l10n pseudo -o lib/l10n/app_en_XA.arb"],
    };

    fn run(&self, ctx: &Ctx, input: PseudoInput) -> Result<Output, Error> {
        arb_output(&input.output)?;
        let project = Project::load(ctx)?;
        let source = input.input.unwrap_or_else(|| project.template());
        let bundle = read_arb(ctx, &source)?;
        let mut entries = bundle.entries.clone();
        let locale_id = locale(input.locale.as_deref().unwrap_or("en_XA"))?;
        for (key, message) in bundle.messages() {
            ctx.execution().check()?;
            let mut literals = Vec::new();
            icu::parse(
                message,
                check::syntax(&project),
                &bundle.names(key),
                |span| literals.push(span),
            )
            .map_err(|error| Error::Failed(format!("{}#/{key}: {error}", ctx.relative(&source))))?;
            let mut pseudo = String::from("［");
            let mut from = 0;
            for span in literals {
                pseudo.push_str(&message[from..span.start]);
                accent(&message[span.clone()], &mut pseudo);
                from = span.end;
            }
            pseudo.push_str(&message[from..]);
            pseudo.push('］');
            // Mutant (`mutant_l10n_pseudo_damages_icu`): accent argument names and ICU syntax.
            if cfg!(mutant = "mutant_l10n_pseudo_damages_icu") {
                pseudo.clear();
                accent(message, &mut pseudo);
            }
            entries.insert(key.to_owned(), Value::String(pseudo));
        }
        entries.insert("@@locale".into(), Value::String(locale_id));
        output(
            ctx,
            &input.output,
            &[&source],
            format::generated(&Bundle { entries }),
        )
    }
}

fn accent(text: &str, output: &mut String) {
    const LOWER: [char; 26] = [
        'á', 'ƀ', 'ç', 'ď', 'é', 'ƒ', 'ğ', 'ħ', 'í', 'ĵ', 'ķ', 'ľ', 'ḿ', 'ñ', 'ó', 'þ', 'ɋ', 'ŕ',
        'š', 'ţ', 'ú', 'ṽ', 'ŵ', 'ẋ', 'ý', 'ž',
    ];
    const UPPER: [char; 26] = [
        'Á', 'Ƀ', 'Ç', 'Ď', 'É', 'Ƒ', 'Ğ', 'Ħ', 'Í', 'Ĵ', 'Ķ', 'Ľ', 'Ḿ', 'Ñ', 'Ó', 'Þ', 'Ɋ', 'Ŕ',
        'Š', 'Ţ', 'Ú', 'Ṽ', 'Ŵ', 'Ẋ', 'Ý', 'Ž',
    ];
    // Mutant (`mutant_l10n_pseudo_leaves_literals`): leave the visible strings unchanged.
    if cfg!(mutant = "mutant_l10n_pseudo_leaves_literals") {
        output.push_str(text);
        return;
    }
    for c in text.chars() {
        let accented = match c {
            'a'..='z' => LOWER[c as usize - 'a' as usize],
            'A'..='Z' => UPPER[c as usize - 'A' as usize],
            _ => c,
        };
        output.push(accented);
        if matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u') {
            output.push(accented);
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Csv,
    Xliff,
}

impl Kind {
    fn of(path: &Path) -> Result<Self, Error> {
        match path.extension().and_then(|part| part.to_str()) {
            Some("csv") => Ok(Self::Csv),
            Some("xlf" | "xliff") => Ok(Self::Xliff),
            _ => Err(Error::Usage(format!(
                "{}: expected a .csv, .xlf or .xliff catalog",
                path.display()
            ))),
        }
    }
}

fn arb_output(path: &Path) -> Result<(), Error> {
    if path.extension().is_some_and(|extension| extension == "arb") {
        Ok(())
    } else {
        Err(Error::Usage(format!(
            "{}: expected an .arb output",
            path.display()
        )))
    }
}

fn read_arb(ctx: &Ctx, path: &Path) -> Result<Bundle, Error> {
    Bundle::parse(&text(ctx, path)?)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))
}

fn filename_locale(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let (_, language) = stem.split_once('_')?;
    locale(language).ok()
}

fn locale(value: &str) -> Result<String, Error> {
    let normalized = value.replace('-', "_");
    let mut parts = normalized.split('_');
    let first = parts.next().unwrap_or_default();
    if !(2..=8).contains(&first.len())
        || !first.bytes().all(|c| c.is_ascii_alphabetic())
        || !parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_alphanumeric())
        })
    {
        return Err(Error::Usage(format!("invalid locale `{value}`")));
    }
    Ok(normalized)
}

fn output(ctx: &Ctx, path: &Path, reads: &[&Path], bytes: Vec<u8>) -> Result<Output, Error> {
    let target = ctx.resolve(path, Access::Write)?;
    for read in reads {
        if target == ctx.resolve(read, Access::Read)? {
            return Err(Error::Usage(format!(
                "{} would replace an input file",
                ctx.relative(&target)
            )));
        }
    }
    let root = ctx.resolve(Path::new("."), Access::Read)?;
    let path = target
        .strip_prefix(root)
        .map_err(|_| {
            Error::Usage(format!(
                "{} has no workspace-relative path",
                target.display(),
            ))
        })?
        .to_owned();
    let exists = target
        .try_exists()
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(&target))))?;
    let change = if exists {
        let previous = ctx.read(&target)?;
        if previous == bytes {
            return Ok(Output::default());
        }
        Change::ReplaceIfUnchanged {
            path,
            bytes,
            expected: previous.into(),
        }
    } else {
        Change::Create { path, bytes }
    };
    Ok(Output::new(vec![change]))
}
