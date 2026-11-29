#version 460 core
#include <flutter/runtime_effect.glsl>

out vec4 fragColor;
uniform ivec2 unsupported;
uniform float signedValue, divisor, uTime;
uniform vec2 offset, iResolution;
uniform float iTime;

vec4 mainImage() {
  float result = pow(signedValue, 2.0);
  vec2 direction = normalize(offset);
  result /= divisor;
  for (int step = 0; step < unsupported.x; ++step) {
    result += direction.x;
  }
  result += sin(uTime);
  return vec4(result + gl_FragCoord.x + iTime + iResolution.x);
}

void main() {
  fragColor = mainImage();
}
