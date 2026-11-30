//! SVG source checks, glyph outlines and conversion to a Flutter `CustomPainter`.

use tinker_core::{Program, Registry};

mod badge;
mod check;
mod command;
mod convert;
mod emit;
mod outline;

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
    registry.add(badge::Badge);
    registry.add(outline::SvgOutline);
    // Mutant (`mutant_svg_check_not_a_checker`): register a command without its check.
    if cfg!(mutant = "mutant_svg_check_not_a_checker") {
        registry.add(check::SvgCheck);
    } else {
        registry.add_check(check::SvgCheck);
    }
}
