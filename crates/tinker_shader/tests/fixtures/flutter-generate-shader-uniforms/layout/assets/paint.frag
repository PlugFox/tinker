#version 460 core
#include <flutter/runtime_effect.glsl>

uniform float gain;
uniform sampler2D firstImage;
#include "parts/palette.glsl"
#include "parts/palette.glsl"
uniform mat2 basis;
uniform mat3 rotation;
uniform vec3 bias;
uniform mat4 transform;
uniform sampler2D secondImage;
uniform highp vec2 size, offset;
uniform float runtimeType;

out vec4 fragColor;

void main() {
  vec2 uv = basis * FlutterFragCoord() / size + offset;
  vec4 base = mix(texture(firstImage, uv), texture(secondImage, uv), gain);
  fragColor = transform * (base + tint + vec4(rotation * bias, runtimeType));
}
