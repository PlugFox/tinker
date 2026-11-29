//! Descriptions of the groups shared by command paths.

#[derive(Debug, Clone, Copy)]
pub struct Group {
    pub path: &'static [&'static str],
    pub about: &'static str,
}

pub const GROUPS: &[Group] = &[
    Group {
        path: &["coverage"],
        about: "Merge line coverage and measure changed lines",
    },
    Group {
        path: &["dart"],
        about: "Dart source tools",
    },
    Group {
        path: &["dart", "lint"],
        about: "Configured Dart pattern rules",
    },
    Group {
        path: &["flutter"],
        about: "Flutter apps: code generated from assets, checks, a running app",
    },
    Group {
        path: &["flutter", "generate"],
        about: "Dart code generated from assets",
    },
    Group {
        path: &["flutter", "assets"],
        about: "Assets bundled with a Flutter project",
    },
    Group {
        path: &["flutter", "l10n"],
        about: "Flutter localization resources and Dart usage",
    },
    Group {
        path: &["gltf"],
        about: "Analyze, check and optimize glTF models",
    },
    Group {
        path: &["image"],
        about: "Raster image checks and optimization",
    },
    Group {
        path: &["svg"],
        about: "SVG files: checks and conversions",
    },
    Group {
        path: &["svg", "generate"],
        about: "Generate vector images and badges",
    },
    Group {
        path: &["shader"],
        about: "Fragment shaders and their Flutter bindings",
    },
    Group {
        path: &["python"],
        about: "Python source tools",
    },
    Group {
        path: &["python", "lint"],
        about: "Configured Python pattern rules",
    },
    Group {
        path: &["rust"],
        about: "Rust source tools",
    },
    Group {
        path: &["rust", "lint"],
        about: "Configured Rust pattern rules",
    },
    Group {
        path: &["ts"],
        about: "TypeScript and TSX source tools",
    },
    Group {
        path: &["ts", "lint"],
        about: "Configured TypeScript and TSX pattern rules",
    },
    Group {
        path: &["yaml"],
        about: "YAML source tools",
    },
    Group {
        path: &["yaml", "lint"],
        about: "Configured YAML pattern rules",
    },
];
