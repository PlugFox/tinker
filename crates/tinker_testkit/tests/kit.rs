//! Exercise fixture isolation, command defaults, and the slow runner with fake commands.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tinker_core::{Command, Ctx, Effect, Error, Exit, Meta, Registry, Render};
use tinker_testkit::{
    FileContent, assert_fix_idempotent, cli, contract, json, slow, snapshot_name,
};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

const fn meta(path: &'static [&'static str], examples: &'static [&'static str]) -> Meta {
    Meta {
        path,
        summary: "A fake fixture command",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples,
    }
}

#[derive(Args, Deserialize, Serialize, JsonSchema, PartialEq, Debug)]
struct Empty {}

#[derive(Serialize, JsonSchema)]
struct Text(String);

impl Render for Text {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self.0)
    }
}

struct WritesFiles;

impl Command for WritesFiles {
    type Input = Empty;
    type Output = Text;

    const META: Meta = Meta {
        effect: Effect::Writes { destructive: false },
        ..meta(&["svg", "fixture-write"], &["svg fixture-write"])
    };

    fn run(&self, ctx: &Ctx, _input: Empty) -> Result<Text, Error> {
        let write = |name: &str, bytes: &[u8]| {
            fs::write(ctx.root().join(name), bytes)
                .map_err(|error| Error::Failed(error.to_string()))
        };
        write("out.txt", b"created\n")?;
        write("in.txt", b"changed\n")?;
        write("binary.dat", b"\x00\xff")?;
        if ctx.root().join("repeat.txt").is_file() {
            let mut content = ctx.read(Path::new("repeat.txt"))?;
            content.push(b'x');
            write("repeat.txt", &content)?;
        }
        Ok(Text("wrote fixture files".into()))
    }
}

struct PrintsRoot;

impl Command for PrintsRoot {
    type Input = Empty;
    type Output = Text;

    const META: Meta = meta(&["svg", "fixture-root"], &["svg fixture-root"]);

    fn run(&self, ctx: &Ctx, _input: Empty) -> Result<Text, Error> {
        Ok(Text(ctx.root().display().to_string()))
    }
}

#[derive(Args, Deserialize, Serialize, JsonSchema, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct ReadInput {
    #[arg(long)]
    repeats: usize,
    message: String,
}

struct ReadsInput;

impl Command for ReadsInput {
    type Input = ReadInput;
    type Output = Text;

    const META: Meta = meta(
        &["svg", "fixture-read"],
        &["--format text svg fixture-read --repeats 2 \"two words\""],
    );

    fn run(&self, _ctx: &Ctx, input: ReadInput) -> Result<Text, Error> {
        Ok(Text(input.message.repeat(input.repeats)))
    }
}

fn register(registry: &mut Registry) {
    registry.add(WritesFiles);
    registry.add(PrintsRoot);
    registry.add(ReadsInput);
}

#[test]
#[should_panic(expected = "the fix changed files when applied twice")]
fn a_fix_fixture_must_be_idempotent() {
    let case = tempfile::tempdir().unwrap();
    fs::write(case.path().join("cmd"), "svg fixture-write\n").unwrap();
    fs::write(case.path().join("repeat.txt"), "original").unwrap();
    assert_fix_idempotent(register, case.path());
}

#[test]
fn a_case_runs_in_a_copy_of_its_folder() {
    // The in-place mutant must write only into a temporary directory too.
    let source = fixture("svg/fixture-write/edit");
    let case = tempfile::tempdir().unwrap();
    let cmd = fs::read(source.join("cmd")).unwrap();
    let input = fs::read(source.join("in.txt")).unwrap();
    fs::write(case.path().join("cmd"), &cmd).unwrap();
    fs::write(case.path().join("in.txt"), &input).unwrap();
    fs::write(case.path().join("binary.dat"), b"\x00\x01").unwrap();

    let outcome = cli(register, case.path());
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    assert_eq!(fs::read(case.path().join("cmd")).unwrap(), cmd);
    assert_eq!(fs::read(case.path().join("in.txt")).unwrap(), input);
    assert_eq!(
        fs::read(case.path().join("binary.dat")).unwrap(),
        b"\x00\x01"
    );
    assert!(!case.path().join("out.txt").exists());
    assert_eq!(fs::read_dir(case.path()).unwrap().count(), 3);
    assert_eq!(outcome.files["binary.dat"], FileContent::Binary { size: 2 });

    let name = snapshot_name(&source.join("cmd"));
    assert_eq!(name, "svg__fixture-write__edit");
    insta::assert_snapshot!(name, outcome.to_string());
}

#[test]
fn the_temporary_root_is_replaced_in_the_outcome() {
    let outcome = cli(register, &fixture("svg/fixture-root/print"));
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    assert_eq!(outcome.stdout, "[ROOT]\n");
    assert_eq!(outcome.stderr, "");
}

#[test]
fn a_cmd_file_cannot_override_the_temporary_root() {
    let case = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    for separator in [" ", "="] {
        fs::write(
            case.path().join("cmd"),
            format!(
                "svg fixture-write --root{separator}\"{}\"\n",
                elsewhere.path().display()
            ),
        )
        .unwrap();
        let result = std::panic::catch_unwind(|| cli(register, case.path()));
        assert!(!elsewhere.path().join("out.txt").exists());
        let panic = result.expect_err("accepted a fixture workspace override");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("the fixture runner supplies --root"),
            "{message}"
        );
    }
}

#[test]
fn a_cmd_file_can_pass_root_as_a_literal_argument() {
    let case = tempfile::tempdir().unwrap();
    fs::write(
        case.path().join("cmd"),
        "svg fixture-read --repeats 1 -- --root\n",
    )
    .unwrap();
    let outcome = cli(register, case.path());
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    assert_eq!(outcome.stdout, "--root\n");
}

#[test]
fn json_and_the_command_line_give_the_same_outcome() {
    let case = fixture("svg/fixture-read/quoted");
    let from_cli = cli(register, &case);
    let from_json = json(
        register,
        &case,
        &["svg", "fixture-read"],
        json!({"message": "two words", "repeats": 2}),
    );
    assert_eq!(from_cli.exit, Exit::Success, "{from_cli}");
    assert_eq!(from_cli.stdout, "two wordstwo words\n");
    assert_eq!(from_cli, from_json);
}

#[derive(Args, Deserialize, Serialize, JsonSchema, PartialEq, Debug)]
struct DifferentDefaults {
    #[arg(long, default_value_t = 3)]
    #[serde(default)]
    size: u32,
}

struct Disagrees;

impl Command for Disagrees {
    type Input = DifferentDefaults;
    type Output = Text;

    const META: Meta = meta(&["disagrees"], &["disagrees"]);

    fn run(&self, _ctx: &Ctx, input: DifferentDefaults) -> Result<Text, Error> {
        Ok(Text(input.size.to_string()))
    }
}

#[test]
#[should_panic(expected = "clap and serde inputs differ in fields: size")]
fn contract_refuses_a_default_clap_and_serde_disagree_on() {
    contract(|registry| registry.add(Disagrees));
}

const fn three() -> u32 {
    3
}

#[derive(Args, Deserialize, Serialize, JsonSchema, PartialEq, Debug)]
struct MatchingDefaults {
    #[arg(long, default_value_t = 3)]
    #[serde(default = "three")]
    size: u32,
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    levels: Vec<u32>,
    #[arg(long)]
    #[serde(default)]
    enabled: bool,
}

struct Agrees;

impl Command for Agrees {
    type Input = MatchingDefaults;
    type Output = Text;

    const META: Meta = meta(&["agrees"], &["agrees --levels 1,2 --enabled"]);

    fn run(&self, _ctx: &Ctx, input: MatchingDefaults) -> Result<Text, Error> {
        Ok(Text(input.size.to_string()))
    }
}

#[test]
fn contract_accepts_a_command_whose_defaults_agree() {
    contract(|registry| {
        registry.add(Agrees);
        register(registry);
    });
}

#[test]
fn a_slow_trial_is_listed_as_ignored_and_fails_without_its_tool() {
    const NAME: &str = "tinker-testkit-absent-tool-13f6e7cd";
    const HINT: &str = "install the synthetic reference tool";
    let seen = Arc::new(Mutex::new(None));
    let make_trial = || {
        let seen = Arc::clone(&seen);
        slow::trial("missing tool", move || {
            slow::tool(NAME, HINT)
                .map(|_| ())
                .inspect_err(|error| *seen.lock().unwrap() = Some(error.clone()))
        })
    };
    let ignored = make_trial();
    assert!(ignored.has_ignored_flag());
    assert!(!libtest_mimic::run(&libtest_mimic::Arguments::default(), vec![ignored]).has_failed());
    assert!(seen.lock().unwrap().is_none());

    let include = libtest_mimic::Arguments::from_iter(["slow", "--include-ignored"]);
    assert!(libtest_mimic::run(&include, vec![make_trial()]).has_failed());
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some(format!("`{NAME}` is not installed: {HINT}").as_str())
    );
}
