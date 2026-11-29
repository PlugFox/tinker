//! Generate typed Flutter shader bindings and check that they are current.

use tinker_core::Registry;

mod layout;
mod source;
mod uniforms;

/// Register the generator and the freshness check.
pub fn register(registry: &mut Registry) {
    registry.add(uniforms::GenerateUniforms);
    // Mutant (`mutant_shader_freshness_not_aggregated`): only the dedicated command checks bindings.
    if cfg!(mutant = "mutant_shader_freshness_not_aggregated") {
        registry.add(uniforms::CheckUniforms);
    } else {
        registry.add_check(uniforms::CheckUniforms);
    }
}
