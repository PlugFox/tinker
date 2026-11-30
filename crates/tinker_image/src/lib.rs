//! Raster diagnostics, sprite atlases and Flutter package asset checks.

mod atlas;
mod check;
mod flutter;
mod optimize;
mod raster;
mod store;

#[cfg(test)]
mod tests;

use tinker_core::{Diagnostic, Location, Registry, Severity};

pub fn register(registry: &mut Registry) {
    registry.add_check(check::ImageCheck);
    registry.add_check(flutter::AssetsCheck);
    registry.add(atlas::ImageAtlas);
    registry.add(optimize::ImageOptimize);
}

fn finding(path: &str, severity: Severity, code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        location: Location::File {
            path: path.into(),
            span: None,
        },
        severity,
        code: code.into(),
        message: message.into(),
        fix: None,
        provenance: None,
    }
}
