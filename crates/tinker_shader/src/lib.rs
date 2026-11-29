//! Generate typed Flutter shader bindings and check fragment shader portability.

use tinker_core::Registry;

mod check;
mod compiler;
mod layout;
mod rules;
mod source;
mod uniforms;

/// Register the shader generator, checkers, and Flutter SDK compiler.
pub fn register(registry: &mut Registry) {
    registry.add_program(&compiler::IMPELLERC);
    registry.add(uniforms::GenerateUniforms);
    // Mutant (`mutant_shader_freshness_not_aggregated`): only the dedicated command checks bindings.
    if cfg!(mutant = "mutant_shader_freshness_not_aggregated") {
        registry.add(uniforms::CheckUniforms);
    } else {
        registry.add_check(uniforms::CheckUniforms);
    }
    // Mutant (`mutant_shader_static_not_aggregated`): only the dedicated command is available.
    if cfg!(mutant = "mutant_shader_static_not_aggregated") {
        registry.add(check::ShaderCheck);
    } else {
        registry.add_check(check::ShaderCheck);
    }
}
