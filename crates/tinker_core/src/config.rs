//! Typed declarations, validation and the editor schema for project configuration.

use std::any::{Any, TypeId, type_name};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use toml_edit::{DocumentMut, Table};

use crate::{Error, path};

/// A shared project configuration section declared with the registry.
pub trait ConfigSection: DeserializeOwned + JsonSchema + Default + Send + Sync + 'static {
    const PATH: &'static [&'static str];
}

/// The section at a command's own path and the input fields it can supply.
#[derive(Debug, Clone, Copy)]
pub struct CommandConfig {
    pub(crate) definition: Definition,
    pub(crate) input_fields: &'static [&'static str],
}

impl CommandConfig {
    /// Declare a section and the optional input fields it can supply by their field names.
    #[must_use]
    pub fn new<S>(input_fields: &'static [&'static str]) -> Self
    where
        S: DeserializeOwned + JsonSchema + Default + Send + Sync + 'static,
    {
        Self {
            definition: Definition::of::<S>(),
            input_fields,
        }
    }
}

type Section = Box<dyn Any + Send + Sync>;
type ParseSection = fn(Option<Table>, &Path, &[&str]) -> Result<Section, Error>;

#[derive(Clone, Copy)]
pub(crate) struct Definition {
    id: TypeId,
    name: &'static str,
    schema: fn(&mut SchemaGenerator) -> Schema,
    parse: ParseSection,
}

impl Definition {
    pub(crate) fn of<S>() -> Self
    where
        S: DeserializeOwned + JsonSchema + Default + Send + Sync + 'static,
    {
        Self {
            id: TypeId::of::<S>(),
            name: type_name::<S>(),
            schema: S::json_schema,
            parse: parse_section::<S>,
        }
    }
}

impl fmt::Debug for Definition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Definition").field(&self.name).finish()
    }
}

pub(crate) type SectionPath = &'static [&'static str];

#[derive(Clone, Debug, Default)]
pub(crate) struct ConfigTree {
    section: Option<(SectionPath, CommandConfig)>,
    children: BTreeMap<&'static str, Self>,
}

impl ConfigTree {
    pub(crate) fn add(&mut self, path: SectionPath, config: CommandConfig) {
        assert!(
            path::is_valid(path),
            "invalid configuration section {}",
            path.join(".")
        );
        let mut node = self;
        for &segment in path {
            if let Some((parent, section)) = node.section {
                assert!(
                    !defines_field(section.definition, segment),
                    "configuration field already declared at {}",
                    [parent, &[segment]].concat().join(".")
                );
            }
            node = node.children.entry(segment).or_default();
        }
        if let Some((_, previous)) = node.section {
            assert_eq!(
                previous.definition.id,
                config.definition.id,
                "conflicting types for configuration section {}",
                path.join(".")
            );
            assert_eq!(
                previous.input_fields,
                config.input_fields,
                "conflicting input fields for configuration section {}",
                path.join(".")
            );
            return;
        }
        for key in node.children.keys() {
            assert!(
                !defines_field(config.definition, key),
                "configuration field already declared at {}.{key}",
                path.join(".")
            );
        }
        node.section = Some((path, config));
    }

    pub(crate) fn load(&self, file: &Path, label: &Path) -> Result<ProjectConfig, Error> {
        let text = fs::read_to_string(file).map_err(|error| file_error(label, error))?;
        let table = text
            .parse::<DocumentMut>()
            .map_err(|error| file_error(label, error))?
            .into_table();
        let mut loaded = ProjectConfig::default();
        self.load_table(table, label, "", &mut loaded)?;
        Ok(loaded)
    }

    pub(crate) fn defaults(&self) -> ProjectConfig {
        let mut loaded = ProjectConfig::default();
        // An absent table only calls Default for each registered declaration.
        self.load_table(Table::new(), Path::new("tinker.toml"), "", &mut loaded)
            .expect("empty configuration uses type defaults");
        loaded
    }

    fn load_table(
        &self,
        mut table: Table,
        file: &Path,
        prefix: &str,
        loaded: &mut ProjectConfig,
    ) -> Result<(), Error> {
        // Mutant (`mutant_config_sections_ignored`): ignore project values and use defaults.
        if cfg!(mutant = "mutant_config_sections_ignored") {
            table = Table::new();
        }
        for (&key, child) in &self.children {
            let key_path = dotted(prefix, key);
            let child_table = table.remove(key).map_or_else(
                || Ok(Table::new()),
                |item| {
                    item.into_table()
                        .map_err(|_| file_error(file, format!("{key_path}: expected a table")))
                },
            )?;
            child.load_table(child_table, file, &key_path, loaded)?;
        }

        if let Some((path, declaration)) = self.section {
            let defaults = input_defaults(&table, declaration.input_fields, file, prefix)?;
            let section =
                (declaration.definition.parse)((!table.is_empty()).then_some(table), file, path)?;
            loaded
                .sections
                .insert(path, LoadedSection { section, defaults });
        } else if let Some((key, _)) = table.iter().next() {
            return Err(file_error(
                file,
                format!("unknown key {}", dotted(prefix, key)),
            ));
        }
        Ok(())
    }

    pub(crate) fn schema(&self) -> Value {
        let mut generator = SchemaGenerator::default();
        // Mutant (`mutant_config_schema_empty`): expose no registered configuration sections.
        let tree = if cfg!(mutant = "mutant_config_schema_empty") {
            &Self::default()
        } else {
            self
        };
        let mut schema = tree.node_schema(&mut generator);
        let defs = generator.take_definitions(false);
        if !defs.is_empty() {
            schema["$defs"] = Value::Object(defs);
        }
        schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
        schema["title"] = json!("tinker.toml");
        let mut schema =
            Schema::try_from(schema).expect("generated configuration schema is an object");
        close_objects(&mut schema);
        schema.to_value()
    }

    fn node_schema(&self, generator: &mut SchemaGenerator) -> Value {
        let mut schema = self.section.map_or_else(
            || json!({"type": "object"}),
            |(_, config)| (config.definition.schema)(generator).to_value(),
        );
        let object = schema
            .as_object_mut()
            .expect("configuration sections have an object schema");
        let properties = object
            .entry("properties")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("schema properties are an object");
        let fields = properties.keys().cloned().collect::<Vec<_>>();
        for (&key, child) in &self.children {
            properties.insert(key.into(), child.node_schema(generator));
        }
        // An absent or empty section uses Default. If any field from the section is
        // supplied, ordinary Serde required fields still apply.
        if let Some(required) = object.remove("required") {
            let dependencies = object
                .entry("dependentRequired")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("dependentRequired is an object");
            for field in fields {
                dependencies.insert(field, required.clone());
            }
        }
        schema
    }
}

fn defines_field(definition: Definition, name: &str) -> bool {
    let schema = (definition.schema)(&mut SchemaGenerator::default());
    schema
        .get("properties")
        .and_then(|properties| properties.get(name))
        .is_some()
}

fn close_objects(schema: &mut Schema) {
    schemars::transform::transform_subschemas(&mut close_objects, schema);
    if let Some(object) = schema.as_object_mut()
        && object.contains_key("properties")
        && !object.contains_key("unevaluatedProperties")
    {
        object
            .entry("additionalProperties")
            .or_insert(Value::Bool(false));
    }
}

fn input_defaults(
    table: &Table,
    fields: &[&str],
    file: &Path,
    prefix: &str,
) -> Result<Map<String, Value>, Error> {
    let mut inputs = Table::new();
    for &field in fields {
        if let Some(value) = table.get(field) {
            inputs.insert(field, value.clone());
        }
    }
    toml_edit::de::from_document(DocumentMut::from(inputs))
        .map_err(|error| file_error(file, format!("{prefix}: {error}")))
}

fn parse_section<S>(table: Option<Table>, file: &Path, path: &[&str]) -> Result<Section, Error>
where
    S: DeserializeOwned + Default + Send + Sync + 'static,
{
    let Some(table) = table else {
        return Ok(Box::new(S::default()));
    };
    let label = path.join(".");
    let mut track = serde_path_to_error::Track::new();
    let mut unknown = None;
    let de = toml_edit::de::Deserializer::from(DocumentMut::from(table));
    let tracked = serde_path_to_error::Deserializer::new(de, &mut track);
    let section = serde_ignored::deserialize::<_, _, S>(tracked, |key| {
        unknown.get_or_insert_with(|| key.to_string());
    });
    // Mutant (`mutant_config_unknown_key_accepted`): accept unrecognized section fields.
    if !cfg!(mutant = "mutant_config_unknown_key_accepted")
        && let Some(key) = unknown
    {
        return Err(file_error(
            file,
            format!("unknown key {}", dotted(&label, &key)),
        ));
    }
    match section {
        Ok(value) => Ok(Box::new(value)),
        // Mutant (`mutant_config_type_unchecked`): ignore failed typed deserialization.
        Err(_) if cfg!(mutant = "mutant_config_type_unchecked") => Ok(Box::new(S::default())),
        Err(error) => {
            let key = track.path().to_string();
            let label = if key == "." {
                label
            } else {
                dotted(&label, &key)
            };
            Err(file_error(file, format!("{label}: {}", error.message())))
        }
    }
}

fn dotted(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn file_error(file: &Path, message: impl fmt::Display) -> Error {
    Error::Usage(format!("{}: {message}", file.display()))
}

struct LoadedSection {
    section: Section,
    defaults: Map<String, Value>,
}

#[derive(Default)]
pub(crate) struct ProjectConfig {
    sections: BTreeMap<SectionPath, LoadedSection>,
}

impl ProjectConfig {
    pub(crate) fn get<S: 'static>(&self, path: &[&str]) -> Option<&S> {
        self.sections
            .iter()
            .find(|(key, _)| **key == path)?
            .1
            .section
            .downcast_ref()
    }

    pub(crate) fn input_defaults(&self, path: SectionPath) -> Option<&Map<String, Value>> {
        self.sections
            .get(path)
            .map(|section| &section.defaults)
            .filter(|defaults| !defaults.is_empty())
    }
}

impl fmt::Debug for ProjectConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectConfig")
            .field("sections", &self.sections.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;

    use clap::Args;
    use serde::{Deserialize, Serialize};

    use crate::{Command, Ctx, Effect, Exit, GROUPS, Meta, Registry, Render, builtin, cli};

    use super::*;

    #[derive(Debug, Default, Deserialize, JsonSchema, PartialEq)]
    #[serde(default)]
    struct Shared {
        directories: Vec<PathBuf>,
    }

    impl ConfigSection for Shared {
        const PATH: &[&str] = &["flutter"];
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(default)]
    struct Settings {
        precision: u8,
        marker: Option<String>,
        limits: Limits,
    }

    impl Default for Settings {
        fn default() -> Self {
            Self {
                precision: default_precision(),
                marker: None,
                limits: Limits::default(),
            }
        }
    }

    #[derive(Debug, Default, Deserialize, JsonSchema)]
    #[serde(default)]
    struct Limits {
        width: u8,
    }

    const fn default_precision() -> u8 {
        2
    }

    #[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
    struct Input {
        #[arg(long, default_value_t = default_precision())]
        #[serde(default = "default_precision")]
        precision: u8,
        #[arg(long)]
        marker: Option<String>,
    }

    impl Render for Input {
        fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
            write!(out, "{}", self.precision)
        }
    }

    struct Tune;

    impl Command for Tune {
        type Input = Input;
        type Output = Input;

        const META: Meta = Meta {
            path: &["flutter", "generate", "tune"],
            summary: "Tune a synthetic generator",
            toolset: None,
            effect: Effect::ReadOnly,
            idempotent: true,
            programs: &[],
            version: 1,
            examples: &["flutter generate tune"],
        };

        fn config() -> Option<CommandConfig> {
            Some(CommandConfig::new::<Settings>(&["precision", "marker"]))
        }

        fn run(&self, _ctx: &Ctx, input: Input) -> Result<Input, Error> {
            Ok(input)
        }
    }

    fn registry() -> Registry {
        let mut registry = Registry::new(GROUPS);
        builtin::register(&mut registry);
        registry.add_config::<Shared>();
        registry.add(Tune);
        registry
    }

    fn write_config(root: &Path, file: &str, text: &str) {
        fs::write(root.join(file), text).unwrap();
    }

    fn run_cli(registry: &Registry, root: &Path, args: &[&str]) -> (Exit, String, String) {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let base = ["tinker", "--root", root.to_str().unwrap()];
        let exit = cli::run(
            registry,
            base.into_iter().chain(args.iter().copied()),
            &mut stdout,
            &mut stderr,
        );
        (
            exit,
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    #[test]
    fn typed_sections_are_loaded_once_with_shared_and_command_defaults() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let registry = registry();
        let empty = registry.context(root).unwrap();
        assert_eq!(empty.config::<Shared>(), Some(&Shared::default()));
        assert_eq!(
            empty
                .command_config::<Settings>(Tune::META.path)
                .unwrap()
                .precision,
            2
        );
        write_config(
            root,
            "tinker.toml",
            r#"
            [flutter]
            directories = ["assets"]
            [flutter.generate.tune]
            precision = 6
            marker = "fixture"
            [flutter.generate.tune.limits]
            width = 11
        "#,
        );
        let ctx = registry.context(root).unwrap();
        write_config(root, "tinker.toml", "invalid");
        assert_eq!(
            ctx.config::<Shared>().unwrap().directories,
            [PathBuf::from("assets")]
        );
        let settings = ctx.command_config::<Settings>(Tune::META.path).unwrap();
        assert_eq!(settings.precision, 6);
        assert_eq!(settings.marker.as_deref(), Some("fixture"));
        assert_eq!(settings.limits.width, 11);
    }

    #[test]
    fn an_unknown_field_names_the_file_and_dotted_key() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let registry = registry();
        write_config(
            root,
            "tinker.toml",
            "[flutter.generate.tune.limits]\ndepth = 11",
        );
        let error = registry.context(root).unwrap_err().to_string();
        assert!(error.contains("tinker.toml"), "{error}");
        assert!(
            error.contains("unknown key flutter.generate.tune.limits.depth"),
            "{error}"
        );
        write_config(root, "tinker.toml", "[flutter.generates]");
        let error = registry.context(root).unwrap_err().to_string();
        assert!(error.contains("unknown key flutter.generates"), "{error}");
    }

    #[test]
    fn a_wrong_type_names_the_file_and_dotted_key() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        write_config(
            root,
            "alternate.toml",
            "[flutter.generate.tune.limits]\nwidth = 'wide'",
        );
        let error = registry()
            .context_with_config(root, Some(Path::new("alternate.toml")))
            .unwrap_err()
            .to_string();
        assert!(error.contains("alternate.toml"), "{error}");
        assert!(
            error.contains("flutter.generate.tune.limits.width"),
            "{error}"
        );
        assert!(error.contains("invalid type"), "{error}");
    }

    #[test]
    fn explicit_cli_values_win_over_the_selected_file() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let registry = registry();
        write_config(
            root,
            "tinker.toml",
            "[flutter.generate.tune]\nprecision = 3",
        );
        write_config(root, "extra.toml", "[flutter.generate.tune]\nprecision = 4");
        for (args, expected) in [
            (&["flutter", "generate", "tune"][..], "3"),
            (
                &["--config", "extra.toml", "flutter", "generate", "tune"],
                "4",
            ),
            (
                &[
                    "flutter",
                    "generate",
                    "tune",
                    "--config",
                    "extra.toml",
                    "--precision",
                    "7",
                ],
                "7",
            ),
        ] {
            let (exit, stdout, stderr) = run_cli(&registry, root, args);
            assert_eq!(exit, Exit::Success, "{stderr}");
            assert_eq!(stdout, expected);
        }
        let (exit, _, stderr) = run_cli(
            &registry,
            root,
            &["--config", "absent.toml", "flutter", "generate", "tune"],
        );
        assert_eq!(exit, Exit::Usage);
        assert!(stderr.contains("absent.toml"), "{stderr}");
    }

    #[test]
    fn explicit_json_values_win_over_file_defaults() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let registry = registry();
        write_config(
            root,
            "tinker.toml",
            "[flutter.generate.tune]\nprecision = 5\nmarker = 'fixture'",
        );
        let ctx = registry.context(root).unwrap();
        let command = registry.get(Tune::META.path).unwrap();
        let defaults = command.run_json(&ctx, json!({})).unwrap().json().unwrap();
        assert_eq!(defaults, json!({"precision": 5, "marker": "fixture"}));
        let explicit = command
            .run_json(&ctx, json!({"precision": 2, "marker": null}))
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(explicit, json!({"precision": 2, "marker": null}));
    }

    #[test]
    fn the_schema_describes_nested_commands_and_shared_sections_without_reading_the_file() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let registry = registry();
        write_config(root, "tinker.toml", "invalid");
        let (exit, stdout, stderr) = run_cli(&registry, root, &["config-schema"]);
        assert_eq!(exit, Exit::Success, "{stderr}");
        let schema: Value = serde_json::from_str(&stdout).unwrap();
        let flutter = &schema["properties"]["flutter"];
        assert_eq!(flutter["properties"]["directories"]["type"], "array");
        let command = &flutter["properties"]["generate"]["properties"]["tune"];
        assert_eq!(command["properties"]["precision"]["type"], "integer");
        assert_eq!(command["additionalProperties"], false);
        assert!(schema["$defs"]["Limits"]["properties"]["width"].is_object());
        assert_eq!(schema["$defs"]["Limits"]["additionalProperties"], false);
        assert_eq!(schema, registry.config_schema());
    }
}
