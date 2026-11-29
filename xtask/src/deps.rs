//! `cargo xtask check-deps` (#56): the layers of D-019, checked on the resolved graph. The shape
//! follows PlugFox/bosun's `xtask/src/deps.rs` (MIT OR Apache-2.0, by the same author); the
//! rules are tinker's.
//!
//! Every workspace crate declares its layer in its manifest:
//!
//! ```toml
//! [package.metadata.tinker]
//! layer = "domain"   # core, lib, domain, frontend, bin or tool
//! dev-only = true    # a lib only: never a normal dependency (the test kit)
//! ```
//!
//! and the rules hold on `cargo metadata --all-features --filter-platform <host>`, so a
//! target-specific dependency counts only when it is active and `RUSTFLAGS=--cfg
//! mutant="..."` is honoured. What a layer may depend on, among the workspace crates:
//!
//! | Layer | May depend on |
//! |---|---|
//! | core | nothing, and it reaches no async runtime ([`ASYNC_RUNTIMES`]) |
//! | lib | core |
//! | domain | core and libs; another domain only through [`DOMAIN_EDGES`], each with its decision |
//! | frontend | core and libs |
//! | bin | everything but tools |
//! | tool | anything; nothing depends on a tool |
//!
//! Dev-dependencies follow the same table and may reach a dev-only lib besides; a normal or
//! build dependency never does. Every crate but a tool is named `tinker` or `tinker_<name>`
//! (D-006), and every crate inherits the workspace lints (`[lints] workspace = true`), where
//! `unsafe_code` is denied.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use cargo_metadata::{CargoOpt, DependencyKind, MetadataCommand};
use toml_edit::Document;

/// Crates that run an async runtime. Core reaches none of them: a command that does async I/O
/// starts its runtime inside its `run` (docs/architecture.md, "Threads").
const ASYNC_RUNTIMES: &[&str] = &["tokio", "async-std", "smol"];

/// The edges between domain crates a decision allows: (from, to, the decision). None yet.
const DOMAIN_EDGES: &[(&str, &str, &str)] = &[];

/// A crate's layer (D-019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Layer {
    Core,
    Lib,
    Domain,
    Frontend,
    Bin,
    Tool,
}

impl Layer {
    const ALL: [Self; 6] = [
        Self::Core,
        Self::Lib,
        Self::Domain,
        Self::Frontend,
        Self::Bin,
        Self::Tool,
    ];

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|layer| layer.name() == text)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Lib => "lib",
            Self::Domain => "domain",
            Self::Frontend => "frontend",
            Self::Bin => "bin",
            Self::Tool => "tool",
        }
    }
}

/// What a workspace crate's manifest says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    /// The declared layer, or why there is none.
    pub(crate) layer: Result<Layer, String>,
    /// `dev-only = true`: never a normal or build dependency.
    pub(crate) dev_only: bool,
    /// `[lints] workspace = true`.
    pub(crate) inherits_lints: bool,
}

/// The dependency graph: normal and build edges of every package (for what core reaches), and
/// the dev edges of the workspace crates.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    pub(crate) members: BTreeMap<String, Member>,
    pub(crate) edges: BTreeMap<String, BTreeSet<String>>,
    pub(crate) dev: BTreeMap<String, BTreeSet<String>>,
}

impl Graph {
    fn direct<'a>(
        edges: &'a BTreeMap<String, BTreeSet<String>>,
        name: &str,
    ) -> impl Iterator<Item = &'a str> {
        edges.get(name).into_iter().flatten().map(String::as_str)
    }

    fn reachable(&self, name: &str) -> BTreeSet<&str> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<&str> = Self::direct(&self.edges, name).collect();
        while let Some(next) = stack.pop() {
            if seen.insert(next) {
                stack.extend(Self::direct(&self.edges, next));
            }
        }
        seen
    }
}

/// Why `from` (of layer `from_layer`) may not depend on the workspace crate `to`, if it may not.
/// `dev` is true for a dev-dependency.
fn refused(
    from: &str,
    from_layer: Layer,
    to: &str,
    to_member: &Member,
    dev: bool,
) -> Option<String> {
    let Ok(to_layer) = to_member.layer else {
        // The missing layer is reported once, on the crate itself.
        return None;
    };
    // Mutant (`mutant_xtask_dev_only_unchecked`): a dev-only lib may be a normal dependency.
    if to_member.dev_only && !cfg!(mutant = "mutant_xtask_dev_only_unchecked") {
        return (!dev).then(|| {
            format!("{from} depends on {to}, which is dev-only: only as a dev-dependency")
        });
    }
    // Mutant (`mutant_xtask_tool_edge_allowed`): a tool may depend on another tool.
    if to_layer == Layer::Tool
        && (!cfg!(mutant = "mutant_xtask_tool_edge_allowed") || from_layer != Layer::Tool)
    {
        return Some(format!(
            "{from} depends on the tool {to}; nothing depends on a tool"
        ));
    }
    let kind = if dev {
        "a dev-dependency on"
    } else {
        "a dependency on"
    };
    match (from_layer, to_layer) {
        (Layer::Core, _) => Some(format!(
            "{from} (core) has {kind} the workspace crate {to}; core depends on none"
        )),
        (Layer::Lib, Layer::Core)
        | (Layer::Domain | Layer::Frontend, Layer::Core | Layer::Lib)
        | (Layer::Bin, Layer::Core | Layer::Lib | Layer::Domain | Layer::Frontend)
        | (Layer::Tool, _) => None,
        (Layer::Domain, Layer::Domain) => {
            let allowed = DOMAIN_EDGES.iter().any(|&(a, b, _)| a == from && b == to);
            // Mutant (`mutant_xtask_domain_edge_allowed`): a domain may depend on any domain.
            (!allowed && !cfg!(mutant = "mutant_xtask_domain_edge_allowed")).then(|| {
                format!(
                    "{from} has {kind} the domain {to}; a domain depends on no other domain \
                     without a decision (D-010), listed in DOMAIN_EDGES"
                )
            })
        }
        (from_layer, to_layer) => Some(format!(
            "{from} ({}) has {kind} {to} ({}); see the layers of D-019",
            from_layer.name(),
            to_layer.name()
        )),
    }
}

/// Every rule violation in the graph, one line each. Empty means the rules hold.
pub(crate) fn violations(graph: &Graph) -> Vec<String> {
    let mut out = Vec::new();
    for (name, member) in &graph.members {
        let layer = match &member.layer {
            Ok(layer) => *layer,
            Err(why) => {
                // Mutant (`mutant_xtask_layer_unchecked`): a crate without a layer passes.
                if !cfg!(mutant = "mutant_xtask_layer_unchecked") {
                    out.push(format!("{name}: {why}"));
                }
                continue;
            }
        };
        if layer != Layer::Tool && name != "tinker" && !name.starts_with("tinker_") {
            out.push(format!(
                "{name} is not named `tinker` or `tinker_<name>` (D-006)"
            ));
        }
        if !member.inherits_lints {
            out.push(format!(
                "{name} does not inherit the workspace lints: add `[lints] workspace = true`"
            ));
        }
        if member.dev_only && layer != Layer::Lib {
            out.push(format!(
                "{name} is dev-only but a {}: only a lib can be",
                layer.name()
            ));
        }
        for (edges, dev) in [(&graph.edges, false), (&graph.dev, true)] {
            for to in Graph::direct(edges, name) {
                if let Some(to_member) = graph.members.get(to)
                    && let Some(why) = refused(name, layer, to, to_member, dev)
                {
                    out.push(why);
                }
            }
        }
        if layer == Layer::Core {
            for reached in graph.reachable(name) {
                // Mutant (`mutant_xtask_core_runtime_allowed`): core may reach a runtime.
                if ASYNC_RUNTIMES.contains(&reached)
                    && !cfg!(mutant = "mutant_xtask_core_runtime_allowed")
                {
                    out.push(format!(
                        "{name} (core) reaches the async runtime {reached}; a command starts \
                         its runtime inside `run` instead"
                    ));
                }
            }
        }
    }
    out
}

/// What the manifest of a workspace crate says: its layer from `metadata`, whether it inherits
/// the workspace lints from the manifest's text.
fn member(metadata: &serde_json::Value, manifest: &str) -> Member {
    let tinker = metadata.get("tinker");
    let layer = match tinker.and_then(|t| t.get("layer")) {
        None => Err("no layer: add `[package.metadata.tinker] layer = \"...\"` (D-019)".to_owned()),
        Some(value) => value.as_str().and_then(Layer::parse).ok_or_else(|| {
            format!(
                "unknown layer {value}, expected one of {}",
                Layer::ALL.map(Layer::name).join(", ")
            )
        }),
    };
    let dev_only = tinker
        .and_then(|t| t.get("dev-only"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let inherits_lints = Document::parse(manifest).is_ok_and(|document| {
        document
            .as_table()
            .get("lints")
            .and_then(|lints| lints.get("workspace"))
            .and_then(toml_edit::Item::as_bool)
            == Some(true)
    });
    Member {
        layer,
        dev_only,
        inherits_lints,
    }
}

fn host_triple() -> Result<String, String> {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "rustc -vV printed no host triple".to_owned())
}

fn load() -> Result<Graph, String> {
    let metadata = MetadataCommand::new()
        .features(CargoOpt::AllFeatures)
        .other_options(vec!["--filter-platform".to_owned(), host_triple()?])
        .exec()
        .map_err(|e| format!("cargo metadata failed: {e}"))?;
    let resolve = metadata
        .resolve
        .as_ref()
        .ok_or("cargo metadata returned no resolve graph")?;

    let name_of: BTreeMap<_, _> = metadata
        .packages
        .iter()
        .map(|p| (&p.id, p.name.to_string()))
        .collect();
    let mut graph = Graph::default();
    for package in metadata.workspace_packages() {
        let manifest = std::fs::read_to_string(&package.manifest_path)
            .map_err(|e| format!("cannot read {}: {e}", package.manifest_path))?;
        graph.members.insert(
            package.name.to_string(),
            member(&package.metadata, &manifest),
        );
    }
    for node in &resolve.nodes {
        let name = name_of[&node.id].clone();
        let of_kind = |dev: bool| -> BTreeSet<String> {
            node.deps
                .iter()
                .filter(|dep| {
                    dep.dep_kinds.iter().any(|k| {
                        if dev {
                            matches!(k.kind, DependencyKind::Development)
                        } else {
                            matches!(k.kind, DependencyKind::Normal | DependencyKind::Build)
                        }
                    })
                })
                .map(|dep| name_of[&dep.pkg].clone())
                .collect()
        };
        if graph.members.contains_key(&name) {
            graph.dev.insert(name.clone(), of_kind(true));
        }
        graph.edges.insert(name, of_kind(false));
    }
    Ok(graph)
}

pub(crate) fn run() -> Result<(), String> {
    let graph = load()?;
    let found = violations(&graph);
    if found.is_empty() {
        println!(
            "dependency rules hold ({} workspace crates)",
            graph.members.len()
        );
        return Ok(());
    }
    for line in &found {
        eprintln!("  {line}");
    }
    Err(format!("{} dependency rule violation(s)", found.len()))
}

#[cfg(test)]
mod tests {
    use super::{Graph, Layer, Member, member, violations};

    fn crate_of(layer: Layer) -> Member {
        Member {
            layer: Ok(layer),
            dev_only: false,
            inherits_lints: true,
        }
    }

    /// A graph of `members` (name and layer), their normal `edges` and their `dev` edges.
    fn graph(members: &[(&str, Layer)], edges: &[(&str, &str)], dev: &[(&str, &str)]) -> Graph {
        let mut g = Graph::default();
        for (name, layer) in members {
            g.members.insert((*name).to_owned(), crate_of(*layer));
        }
        for (from, to) in edges {
            g.edges
                .entry((*from).to_owned())
                .or_default()
                .insert((*to).to_owned());
        }
        for (from, to) in dev {
            g.dev
                .entry((*from).to_owned())
                .or_default()
                .insert((*to).to_owned());
        }
        g
    }

    fn dev_only(g: &mut Graph, name: &str) {
        g.members.get_mut(name).unwrap().dev_only = true;
    }

    /// The layout docs/architecture.md describes, with every allowed kind of edge.
    fn layout() -> Graph {
        let mut g = graph(
            &[
                ("tinker", Layer::Bin),
                ("tinker_core", Layer::Core),
                ("tinker_testkit", Layer::Lib),
                ("tinker_syntax", Layer::Lib),
                ("tinker_svg", Layer::Domain),
                ("tinker_lint", Layer::Domain),
                ("tinker_mcp", Layer::Frontend),
                ("xtask", Layer::Tool),
            ],
            &[
                ("tinker", "tinker_core"),
                ("tinker", "tinker_svg"),
                ("tinker", "tinker_lint"),
                ("tinker", "tinker_mcp"),
                ("tinker_testkit", "tinker_core"),
                ("tinker_syntax", "tinker_core"),
                ("tinker_svg", "tinker_core"),
                ("tinker_svg", "usvg"),
                ("tinker_lint", "tinker_core"),
                ("tinker_lint", "tinker_syntax"),
                ("tinker_mcp", "tinker_core"),
                ("tinker_mcp", "tokio"),
                ("tinker_core", "serde"),
                ("xtask", "cargo_metadata"),
            ],
            &[
                ("tinker_core", "tinker_testkit"),
                ("tinker_svg", "tinker_testkit"),
                ("tinker_lint", "tinker_testkit"),
                ("tinker_mcp", "tinker_testkit"),
            ],
        );
        dev_only(&mut g, "tinker_testkit");
        g
    }

    #[test]
    fn the_layout_of_the_architecture_passes() {
        assert_eq!(violations(&layout()), Vec::<String>::new());
    }

    #[test]
    fn a_domain_that_depends_on_another_domain_is_refused() {
        let mut g = layout();
        g.edges
            .get_mut("tinker_svg")
            .unwrap()
            .insert("tinker_lint".to_owned());
        let found = violations(&g);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("tinker_svg") && found[0].contains("D-010"),
            "{found:?}"
        );

        // A dev-dependency between domains is refused alike: it would build the other domain
        // in every run of this one's tests.
        let mut g = layout();
        g.dev
            .get_mut("tinker_svg")
            .unwrap()
            .insert("tinker_lint".to_owned());
        assert_eq!(violations(&g).len(), 1);
    }

    #[test]
    fn a_frontend_never_depends_on_a_domain_and_core_on_nothing() {
        let mut g = layout();
        g.edges
            .get_mut("tinker_mcp")
            .unwrap()
            .insert("tinker_svg".to_owned());
        g.edges
            .get_mut("tinker_core")
            .unwrap()
            .insert("tinker_syntax".to_owned());
        let found = violations(&g);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found.iter().any(|f| f.starts_with("tinker_core (core)")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|f| f.starts_with("tinker_mcp (frontend)")),
            "{found:?}"
        );
    }

    #[test]
    fn a_crate_without_a_layer_is_refused() {
        let mut g = layout();
        g.members.get_mut("tinker_svg").unwrap().layer = Err("no layer".to_owned());
        let found = violations(&g);
        assert_eq!(found, ["tinker_svg: no layer"]);
    }

    #[test]
    fn a_dev_only_lib_is_never_a_normal_dependency() {
        let mut g = layout();
        g.edges
            .get_mut("tinker_svg")
            .unwrap()
            .insert("tinker_testkit".to_owned());
        let found = violations(&g);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("dev-only"), "{found:?}");
    }

    #[test]
    fn core_may_not_reach_an_async_runtime() {
        let mut g = layout();
        g.edges
            .get_mut("tinker_core")
            .unwrap()
            .insert("helper".to_owned());
        g.edges
            .entry("helper".to_owned())
            .or_default()
            .insert("tokio".to_owned());
        let found = violations(&g);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("tokio"), "{found:?}");
    }

    #[test]
    fn names_lints_and_tools_are_checked() {
        let mut g = layout();
        g.members.insert(
            "helpers".to_owned(),
            Member {
                layer: Ok(Layer::Lib),
                dev_only: false,
                inherits_lints: false,
            },
        );
        g.edges
            .get_mut("tinker_lint")
            .unwrap()
            .insert("xtask".to_owned());
        g.members.get_mut("tinker_svg").unwrap().dev_only = true;
        let found = violations(&g);
        assert!(
            found.iter().any(|f| f.contains("helpers is not named")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|f| f.contains("helpers does not inherit")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|f| f.contains("the tool xtask")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|f| f.contains("tinker_svg is dev-only")),
            "{found:?}"
        );
    }

    #[test]
    fn a_tool_cannot_depend_on_another_tool() {
        let g = graph(
            &[("xtask", Layer::Tool), ("other_tool", Layer::Tool)],
            &[("xtask", "other_tool")],
            &[],
        );
        let found = violations(&g);
        assert_eq!(
            found,
            ["xtask depends on the tool other_tool; nothing depends on a tool"]
        );
    }

    #[test]
    fn a_manifest_gives_its_layer_and_its_lints() {
        let metadata = serde_json::json!({ "tinker": { "layer": "lib", "dev-only": true } });
        let manifest = "[package]\nname = \"x\"\n\n[lints]\nworkspace = true\n";
        assert_eq!(
            member(&metadata, manifest),
            Member {
                layer: Ok(Layer::Lib),
                dev_only: true,
                inherits_lints: true,
            }
        );

        let none = member(&serde_json::Value::Null, "[package]\nname = \"x\"\n");
        assert!(none.layer.unwrap_err().contains("no layer"));
        assert!(!none.inherits_lints);

        let unknown = member(&serde_json::json!({ "tinker": { "layer": "plugin" } }), "");
        assert!(unknown.layer.unwrap_err().contains("plugin"));
    }
}
