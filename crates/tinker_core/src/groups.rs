//! Descriptions of the groups shared by command paths.

#[derive(Debug, Clone, Copy)]
pub struct Group {
    pub path: &'static [&'static str],
    pub about: &'static str,
}

pub const GROUPS: &[Group] = &[
    Group {
        path: &["flutter"],
        about: "Flutter apps: code generated from assets, checks, a running app",
    },
    Group {
        path: &["flutter", "generate"],
        about: "Dart code generated from assets",
    },
    Group {
        path: &["svg"],
        about: "SVG files: checks and conversions",
    },
];
