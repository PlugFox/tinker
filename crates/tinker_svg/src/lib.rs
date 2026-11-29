//! SVG commands backed by usvg's normalization.

use tinker_core::{Program, Registry};

mod command;
mod convert;
mod emit;

/// Flutter SDK used to analyze generated Dart.
pub const FLUTTER: Program = Program {
    id: "flutter",
    names: &["flutter", "flutter.bat"],
    version_args: &["--version"],
    version_pattern: r"Flutter (\d+\.\d+\.\d+(?:-[\w.]+)?)",
    known_good: ">=3.47.9, <4",
    install: "Install the Flutter SDK: https://docs.flutter.dev/get-started/install",
};

/// Register the SVG commands and the analyzer used by their slow tests.
pub fn register(registry: &mut Registry) {
    registry.add_program(&FLUTTER);
    registry.add(command::Svg2Canvas);
}
