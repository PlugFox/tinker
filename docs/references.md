# References

The projects tinker depends on, ports from or runs, what each is for, and how it may be
used (D-011). Licences are as known when an entry was written; the import of each one
re-checks it, and deny.toml enforces the dependency half.

How a project may be used:

- **depend** -- a crate in the dependency graph;
- **port** -- code copied and adapted, its notice kept in the ported file's header;
- **idea** -- the design is borrowed, no code;
- **run** -- an external program, found on the machine (D-015); always the case for a
  copyleft or proprietary tool.

## Core and frontends

| Project | Licence | Use | For |
|---|---|---|---|
| clap | MIT OR Apache-2.0 | depend | the CLI, derived from each command's input |
| serde, serde_json | MIT OR Apache-2.0 | depend | command input and output as JSON |
| schemars | MIT | depend | command input and output schemas |
| serde_ignored, serde_path_to_error | MIT OR Apache-2.0 | depend | project configuration key errors |
| rayon | MIT OR Apache-2.0 | depend | the CPU pool |
| tokio | MIT | depend | I/O: VM Service, adb, MCP, processes |
| ignore | Unlicense OR MIT | depend | the parallel, gitignore-aware walk |
| dunce | CC0-1.0 OR MIT-0 OR Apache-2.0 | depend | canonical workspace paths |
| similar | Apache-2.0 | depend | unified diffs for proposed changes |
| tempfile | MIT OR Apache-2.0 | depend | same-directory temporary files for atomic writes and output capture for program probes |
| regex, semver | MIT OR Apache-2.0 | depend | parsing external program versions and testing known-good requirements |
| blake3 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | depend | stable diagnostic fingerprints and content hashes, using its Rust implementation |
| ctrlc | MIT OR Apache-2.0 | depend | cooperative Ctrl-C cancellation in the CLI |
| fluent-uri | MIT | depend | percent-decoding and resolving SARIF artifact references |
| insta | Apache-2.0 | depend (dev) | snapshot tests |
| ratatui, ratatui-image | MIT | depend | the TUI and images in the terminal |
| rmcp (the Rust MCP SDK) | Apache-2.0 | depend | the MCP server |
| filedescriptor | MIT | depend | route stdout to stderr while retaining the MCP transport |
| dist | MIT OR Apache-2.0 | run | release archives for the Action |
| datatest-stable | MIT OR Apache-2.0 | depend (dev) | one test per fixture folder (D-021) |
| libtest-mimic | MIT OR Apache-2.0 | depend (dev) | the slow tier's harness: tests listed as ignored |

## Tests and repository tasks

| Project | Licence | Use | For |
|---|---|---|---|
| cargo-nextest | Apache-2.0 OR MIT | run | the test runner (D-021) |
| cargo-llvm-cov | Apache-2.0 OR MIT | run | line coverage, per crate and in the gate (D-023) |
| cargo-insta (insta's CLI) | Apache-2.0 | run | reviewing snapshots; orphaned snapshots in the gate |
| cargo-hack | Apache-2.0 OR MIT | run | every feature of the binary built alone, in the gate |
| PlugFox/bosun, `xtask/` | MIT OR Apache-2.0 | port | the mutant runner and its registry (D-022); the shape of the dependency rules and of the fixture lint |
| cargo_metadata | MIT | depend | the resolved graph `cargo xtask check-deps` reads |
| toml_edit | MIT OR Apache-2.0 | depend | project configuration, mutant registry, coverage floors and manifest lints |
| regex | MIT OR Apache-2.0 | depend | the fixture lint's patterns |
| serde_json | MIT OR Apache-2.0 | depend | the JSON of cargo-llvm-cov |
| tempfile | MIT OR Apache-2.0 | depend | isolated release generation and the xtask's tests |

## check

| Project | Licence | Use | For |
|---|---|---|---|
| tree-sitter | MIT | depend | shared C runtime for syntax trees and queries |
| ast-grep (`ast-grep-core`, `ast-grep-config`, `ast-grep-language`) | MIT | depend | pattern matching, YAML rule compilation and feature-selected language adapters |
| tree-sitter-dart, tree-sitter-rust, tree-sitter-typescript, tree-sitter-python, tree-sitter-yaml | MIT | depend | generated C grammar tables and C scanners selected through ast-grep |
| Ruff | MIT | idea | safe and unsafe fixes, preview rules, checks against real repositories |
| oxc, Biome | MIT / MIT OR Apache-2.0 | idea | fast multi-language linting in Rust |
| zizmor | MIT | port or depend | GitHub Actions security rules |
| actionlint | MIT | run | GitHub workflow checks |
| SARIF 2.1.0 | OASIS standard | format | reading other linters, writing for code scanning |

## shader

| Project | Licence | Use | For |
|---|---|---|---|
| naga | MIT OR Apache-2.0 | depend | parsing, validation, translation between shading languages |
| wgpu | MIT OR Apache-2.0 | depend | headless render tests |
| impellerc (Flutter engine) | BSD-3-Clause | run | compiling Flutter fragment shaders for every target |
| glslang | BSD-3-Clause and others | run | reference GLSL validation |
| Mali Offline Compiler (Arm) | proprietary, free of charge | run | static cost per GPU |
| tree-sitter-glsl | MIT | depend | reading uniform declarations, pattern rules |
| tree-sitter-wgsl-bevy | MIT | depend | parsing WGSL with generated C tables and a C scanner |

The shader binding layout follows source order for Flutter's float and sampler slots.
The slow test compares it to `impellerc --sksl --iplr --json` runtime metadata. Vulkan
reflection packs float uniforms into a backend buffer and reflects its physical layout.
[Flutter fragment shaders](https://docs.flutter.dev/ui/design/graphics/fragment-shaders)

## svg and image

| Project | Licence | Use | For |
|---|---|---|---|
| usvg, resvg | Apache-2.0 OR MIT | depend | normalizing and rasterizing SVG |
| svgtypes | Apache-2.0 OR MIT | depend | SVG viewport and glyph color parsing |
| simplecss | Apache-2.0 OR MIT | depend | SVG style declarations checked during outlining |
| [iOverlay](https://github.com/iShape-Rust/iOverlay) | MIT OR Apache-2.0 | depend | union and winding rules for glyph contours |
| roxmltree | MIT OR Apache-2.0 | depend | original SVG elements, attributes and positions for `svg check` |
| Flutter SDK | BSD-3-Clause | run (dev) | analyzing generated Flutter painters |
| image, image-webp | MIT OR Apache-2.0 | depend | decoding and encoding raster formats |
| flate2 | MIT OR Apache-2.0 | depend | lossless PNG recompression |
| zlib-rs | Zlib | depend | the Rust backend used by flate2 |
| crc32fast | MIT OR Apache-2.0 | depend | checksums for rewritten PNG chunks |
| base64 | MIT OR Apache-2.0 | depend | binary optimization cache values |
| kamadak-exif | BSD-2-Clause | depend | reading EXIF |
| moxcms | BSD-3-Clause OR Apache-2.0 | depend | identifying embedded colour profiles in Rust |
| globset | MIT OR Unlicense | depend | workspace-relative SVG selection and image budget patterns |
| serde-saphyr | MIT OR Apache-2.0 | depend | Flutter asset declarations |
| kurbo | MIT OR Apache-2.0 | depend | Android vector drawable geometry and glyph curve flattening |
| libimagequant, pngquant | GPL-3.0 | run | lossy PNG quantization, never linked |
| libwebp | BSD-3-Clause | depend, optional | lossy WebP |
| Basis Universal | Apache-2.0 | reference | UASTC and ETC1S encoding for the KTX2 follow-up (#61) |
| unicode-bidi | MIT OR Apache-2.0 | depend | badge text direction |
| harfrust | MIT | depend | badge glyph shaping and advance |
| read-fonts | MIT OR Apache-2.0 | depend | badge glyph contours and font metrics |
| [DejaVu Sans 2.37](https://github.com/dejavu-fonts/dejavu-fonts/releases/tag/version_2_37) | Bitstream Vera and Arev licences | embed | badge font, with notices in `LICENSE` |
| Shields.io badge style | CC0-1.0 | idea | the look of badges |

The optimizer uses the Rust zlib backend because recent oxipng releases require
native libdeflate even when configured to compress with Zopfli.

## gltf

| Project | Licence | Use | For |
|---|---|---|---|
| [Khronos glTF 2.0](https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html) | Khronos specification | format | scene graph, resource references and mesh topology |
| [gltf](https://github.com/gltf-rs/gltf) | MIT OR Apache-2.0 | depend | reading glTF and GLB |
| [Khronos glTF-Validator](https://github.com/KhronosGroup/glTF-Validator) | Apache-2.0 | run | optional validation of a model |
| [glTF Transform](https://github.com/donmccurdy/glTF-Transform) | MIT | run (dev) | reference for pruning, deduplication and simplification |
| [meshopt-pure](https://github.com/qbart/meshopt-pure) | MIT | depend | Rust port of [meshoptimizer](https://github.com/zeux/meshoptimizer) for simplification and vertex cache and fetch order |

## regex and coverage

| Project | Licence | Use | For |
|---|---|---|---|
| eslint-plugin-regexp | MIT | port | regular expression rules |
| recheck | MIT | port | ReDoS analysis |
| regex-syntax | MIT OR Apache-2.0 | depend | parsing Rust's flavour |
| regress | MIT OR Apache-2.0 | depend | parsing the ECMAScript flavour |
| lcov, Cobertura, Istanbul formats | -- | format | reading coverage reports |

## l10n, flutter, device, profile

| Project | Licence | Use | For |
|---|---|---|---|
| ARB format, ICU MessageFormat | -- | format | localization files and messages |
| serde-saphyr | MIT OR Apache-2.0 | depend | Flutter l10n.yaml settings |
| csv, csv-core | Unlicense OR MIT | depend | localization spreadsheet interchange |
| roxmltree | MIT OR Apache-2.0 | depend | parsing XLIFF for localization interchange |
| [XLIFF 2.0](https://docs.oasis-open.org/xliff/xliff-core/v2.0/os/xliff-core-v2.0-os.html) | OASIS standard | format | exchange with translation tools |
| Dart VM Service protocol | BSD-3-Clause | format | attaching to a running Flutter app |
| adb_client | check at import | depend | the adb server protocol in Rust |
| Android platform tools (`adb`) | Apache-2.0 | run | Android devices |
| Xcode `simctl`, `devicectl` | proprietary | run | iOS simulators and devices |
| Perfetto `trace_processor` | Apache-2.0 | run | Perfetto and Chrome traces |
| Tracy `tracy-csvexport`, `tracy-capture` | BSD-3-Clause | run | Tracy captures |
