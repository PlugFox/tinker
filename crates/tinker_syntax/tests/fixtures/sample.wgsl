/* Exterior /* nested */ comment. */
@group(0) @binding(0)
var<uniform> tint: vec4<f32>;

@fragment
fn shade() -> @location(0) vec4<f32> {
    return tint;
}
