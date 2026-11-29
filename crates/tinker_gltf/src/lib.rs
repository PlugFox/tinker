//! Analyze glTF geometry, check target budgets, and optimize models.

use tinker_core::Registry;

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
