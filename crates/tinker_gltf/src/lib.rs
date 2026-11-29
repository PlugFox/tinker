//! Analyze glTF geometry, check target budgets, and optimize models.

use tinker_core::Registry;
// These imports keep the shared crate buildable on each issue branch during development.
use {
    base64 as _, clap as _, gltf as _, image as _, meshoptimizer as _, schemars as _, serde as _,
    serde_json as _, tempfile as _,
};

mod check;
mod density;
mod model;
mod optimize;

/// Register the glTF commands.
pub fn register(registry: &mut Registry) {
    density::register(registry);
    check::register(registry);
    optimize::register(registry);
}
