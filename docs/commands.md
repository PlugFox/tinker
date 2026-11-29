# Commands

The families tinker is meant to have, what each does, what it is built from, and where the
difficulty is. A family is a domain of work; the crate a command lives in (D-019) and the path
a user calls it by (D-018) are chosen separately. The issues carry the order and the detail.
Sizes and sources are estimates until a command exists.

## The command tree

Provisional: each command's issue fixes its path. A path reads namespace, group, command
(docs/frontends.md, "CLI").

| Path | Crate | Issues |
|---|---|---|
| `commands`, `doctor`, `check [path]` | `tinker_core` | #11 #14 #15 |
| `mcp`, `tui` | `tinker_mcp`, `tinker_tui` | #18 #19 |
| `dart lint check [path]...`, `dart lint rules`, also under `rust`, `ts`, `python` and `yaml` | `tinker_lint` | #22 #25 #26 |
| `flutter generate svg2canvas <svg> -o <dart>` | `tinker_svg` | #36 |
| `svg check [path]... [--icon]`, `svg outline [path]`, `svg generate badge ...` | `tinker_svg` | #37 #55 #38 |
| `flutter generate shader-uniforms <frag> -o <dart>` | `tinker_shader` | #31 |
| `shader check`, `shader cost`, `shader convert`, `shader insert` | `tinker_shader` | #32 #35 #33 |
| `shader render` | `tinker_shader_render` (wgpu) | #34 |
| `image check [path]`, `image optimize [path]`, `flutter assets check` | `tinker_image` | #39 #40 |
| `image atlas ...` | `tinker_atlas` (Basis Universal, C++) | #41 |
| `flutter l10n check`, `export`, `import`, `pseudo`, `format` | `tinker_l10n` | #52 #53 #54 |
| `flutter app attach`, `flutter app repaint-audit` | `tinker_flutter` | #48 #49 |
| `gltf density`, `check`, `prune`, `simplify` | `tinker_gltf` | #42 #43 #44 |
| `regex check [path]` | `tinker_regex` | #45 #46 |
| `coverage merge`, `diff`, `check` | `tinker_coverage` | #47 |
| `github workflows check`, `github issues check` | `tinker_github` | #28 #29 |
| `figma check <file>` | `tinker_figma` | #30 |
| `android ...`, `ios ...` | `tinker_device` | #50 |
| `trace summary`, `trace diff` | `tinker_trace` | #51 |
| invariants, inside `check` | `tinker_invariant` | #23 |

## check -- rules, invariants, fixes

The linter: pattern rules on tree-sitter, invariants that span files and formats, other
linters' reports read into one, baselines, and fixes. Its own document is docs/check.md.

## github -- workflows, actions and issues

- **Workflows and actions.** actionlint and zizmor are run or ported, not redone (D-002).
  On top of them: actions pinned by commit with the release named, least-privilege
  `permissions`, `concurrency` on pull requests, no secrets in `run:` interpolation, no
  `pull_request_target` checking out the pull request, and invariants across files -- a
  workflow change that a document must follow, a composite action's inputs against its
  callers.
- **Issues.** An issue is a remote source read through the API: a body that follows its
  template's sections, labels from the repository's set, a parent where the project
  expects one, references that resolve. A fix is a proposed edit, never one made on
  someone's behalf (D-017).

## figma -- design files

- A Figma file is a remote source: its document tree read through the REST API and
  cached. Checks against a design system: fills and text not bound to variables or
  styles, detached instances, spacing off the grid, naming of layers and components,
  variables of one collection compared with the tokens in code.
- The REST API cannot change nodes, so a fix is a report a plugin or a person applies.

## shader -- fragment shaders

- **Typed uniform setters.** A fragment shader's uniform declarations become a generated
  Dart type that sets them by name. Uniforms passed as a flat list of floats by index fail
  silently when the list and the declarations drift apart -- no compiler sees both sides --
  and a generated setter makes that mistake impossible. `check` then only verifies that the
  generated file is current.
- **Checks.**
  - Compile for every target the runtime uses (Flutter's `impellerc`: SkSL, Metal, GLES,
    Vulkan), so "works on one platform, breaks on another" is caught before a device is.
  - The runtime's constraints on a fragment program: the coordinate helper instead of
    `gl_FragCoord`, the permitted uniform types, the shading language's restrictions on
    loops.
  - NaN hazards: `pow` of a possibly negative base, `normalize` of a possibly zero vector,
    division by a value that can reach zero.
  - Leftovers of code ported from a shader playground: `iResolution`, `mainImage`,
    `iTime`.
  - A time uniform that grows without bound loses precision on mobile GPUs after a long
    session.
- **A function library.** Signed distance functions, noise and easing, inserted into a
  shader together with whatever they depend on; translation between GLSL, WGSL and MSL
  through naga. Which of these comes first is open (O-1).
- **Render tests.** A shader rendered headless with fixed uniforms (impellerc to SPIR-V,
  naga, wgpu) and compared against a golden image; frames scanned for NaN and black
  pixels. Whether naga accepts what impellerc emits needs a spike first. GitHub's runners
  have no GPU, so CI renders on a software rasterizer, slowly.
- **Static cost.** Cycles and registers per GPU from a vendor's offline compiler (Arm's
  Mali Offline Compiler), wrapped. A desktop GPU's timing says nothing about a phone.

## svg -- vector images and badges

- **SVG to Flutter code.** `flutter generate svg2canvas` generates a `CustomPainter` from
  normalized SVG geometry. It preserves fill rules, gradients, strokes, clips and group
  opacity. It reports and omits elements that use masks, filters, patterns, raster images,
  text or dashed strokes. Coordinates are rounded to keep the Dart source small.
- **Checks.** `svg check` reports unsupported flutter_svg features at their original
  source positions. `--icon` checks for a single paint colour, a square `viewBox`,
  no raster images or strokes, and the byte limit set by `--max-bytes` (default 8192).
  The default renderer checks also run through `tinker check`.
- **Strokes to fills.** Icon font generators and other fill-only consumers drop strokes or
  close an open path into a blob. Every stroke becomes a closed fill outline -- width, caps,
  joins, miter limit and dashes honoured -- overlapping contours are united under the non-zero
  rule, and the result is rasterized beside the source with resvg and compared, so the
  conversion never silently changes the picture. It is the safe fix of the icon check "no
  strokes, closed fills only". picosvg does this in Python.
- **Badges.** A label and a value -- a coverage percentage, a bundle size, a count -- as an
  SVG in the familiar flat style, with text measured from an embedded font, and rasterized
  to PNG or WebP through resvg. Lossless WebP is pure Rust; lossy needs libwebp.

## image -- raster images and textures

- **Checks.**
  - Budgets per path glob: a landing page's images are not a test fixture's.
  - Format fit: a photograph stored as PNG, an alpha channel that is fully opaque, a
    colour profile other than sRGB.
  - Metadata: EXIF with GPS coordinates in a shipped asset.
  - Flutter assets: declared in `pubspec.yaml`, present on disk, referenced in code;
    resolution variants (`2.0x/`, `3.0x/`) present and exactly scaled; a raster shown
    larger than its pixels on a 3x screen.
  - Store requirements: the App Store's 1024 x 1024 icon must have no alpha channel; an
    Android adaptive icon's content must stay inside the safe zone (66 dp of 108).
  - Dark themes: a transparent image with dark content that vanishes on a dark
    background.
  - Duplicates: the same picture under two names (perceptual hash).
  - Text baked into a raster cannot be translated (OCR or a vision model; optional).
- **Fixes.** Lossless optimization (oxipng) and metadata stripping are safe fixes; format
  conversion and generated variants change pixels and are unsafe ones (docs/check.md).
- **Texture atlases.** Sprites packed into pages with padding and edge extrusion so mip
  levels do not bleed, premultiplied alpha, then encoded to KTX2 with Basis Universal
  (UASTC or ETC1S) and zstd, with the sprite rectangles as data. Flutter's `Image` does not
  load KTX2: for a Flutter UI the atlas is a PNG or WebP drawn with `drawAtlas`, and KTX2
  serves 3D renderers (`KHR_texture_basisu`).

## gltf -- 3D models

- **Dense nodes.** Where a model spends its triangles: triangles per unit of bounding-box
  or surface area per node and mesh, clusters found on a voxel grid inside a mesh, the
  distribution of edge lengths. A tiny part with as many triangles as the hull is the
  typical finding. "Dense" is relative to the size on screen, so without a camera or a
  profile it is a ranking, not a verdict. A heat map of density can be rendered for the
  TUI and for an agent.
- **Checks against a target profile.** Vertex and triangle budgets per model and per level
  of detail, draw calls (primitives times materials), texture sizes and compression,
  unused nodes, materials and accessors, a normal map without tangents, degenerate
  triangles, scale and up axis, joints per vertex, required extensions the target renderer
  lacks. The Khronos validator covers validity and is wrapped or ported. Which targets the
  profiles are written for is open (O-2).
- **Fixes.** Pruning and deduplication are safe; simplification to a budget and generated
  levels of detail (meshoptimizer) are unsafe. glTF Transform is the reference for most of
  them. USDZ and FBX are out of scope: FBX converts to glTF at the boundary.

## regex -- regular expressions in code

- Literals found by tree-sitter: `RegExp(r'...')` in Dart, `re.compile` in Python,
  `/.../` in TypeScript, `Regex::new` in Rust.
- Parsed per **flavour** -- ECMAScript for Dart and TypeScript, Python's `re`, Rust's
  `regex` without look-around -- since one pattern means different things in each.
- Checks ported from eslint-plugin-regexp: useless escapes, duplicate characters in a
  class, empty alternatives, quantifiers that can be simplified, and more.
- **Catastrophic backtracking** (ReDoS): nested and overlapping quantifiers, after
  recheck's analysis.

## coverage -- test coverage

- Read what the test tools already write -- lcov (Dart, cargo-llvm-cov), Cobertura
  (coverage.py), Istanbul -- and instrument nothing.
- Merge reports across languages, normalize their paths, leave generated files out.
- Coverage of the changed lines of a pull request, thresholds per path, a badge (svg).
- Dart omits files no test loaded; they are added at zero, or the total lies.

## l10n -- localization

- `flutter l10n check` uses Flutter's `l10n.yaml` settings and defaults to
  `lib/l10n/app_en.arb`. It checks missing keys, placeholder compatibility,
  nested ICU choices and unused Dart references. The parser follows Flutter's
  apostrophe escaping option.
- Hard-coded user-facing strings in Dart widgets, found with tree-sitter.
- Exchange with translators: export to CSV or XLIFF and import back; ARB formatting as a
  safe fix; pseudo-localization -- accented, lengthened strings -- to catch layouts that
  overflow before a real translation does.

## flutter -- a running Flutter app

- A client for the Dart VM Service (JSON-RPC over WebSocket) that attaches to a running
  app in debug or profile mode.
- **Repaint audit.** The widget, render and layer trees (`ext.flutter.inspector.*`,
  `debugDumpLayerTree`), repaint counts per boundary over a time window from the timeline,
  and the sources of offscreen layers (`Opacity`, `ShaderMask`, `BackdropFilter`, a clip
  with anti-aliasing). Heuristics name the suspects: a boundary that always repaints with
  its parent is useless; a static subtree beside an animation without one repaints for
  nothing. The tree only exists at run time; it cannot be read from source. Some signals
  need debug-only flags while performance is measured in profile mode (O-8).

## device -- phones and simulators

- Android over adb -- through a Rust client of the adb server protocol or the `adb`
  program: devices, install, logcat with structure, screenshots, input, `dumpsys gfxinfo
  framestats` (jank and frame-time percentiles), a Perfetto capture handed to `profile`.
- iOS simulators and devices through `simctl` and `devicectl`.
- Installing, uninstalling and clearing data are destructive and marked so for MCP.

## profile -- traces

- Perfetto and Chrome JSON traces -- what Flutter and Android emit -- through Perfetto's
  `trace_processor`.
- Tracy captures through Tracy's own `tracy-csvexport` and `tracy-capture`. Tracy's file
  format changes between versions and has no Rust reader, so it is not ported.
- One analysis over both: the zones with the most self time, the distribution of frame
  times with p95 and p99, spikes, and the difference between two captures. Which source
  comes first is open (O-6).
