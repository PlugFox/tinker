#version 460 core
#include <flutter/runtime_effect.glsl>

out vec4 fragColor;
uniform float raw;
uniform float u_time;
#define STEPS 4
const int LAST_STEP = STEPS - 1;

void main() {
  // Shader playground words in comments are harmless: iTime, mainImage.
  float value = pow(abs(raw), 2.0);
  vec2 direction = normalize(vec2(raw, 1.0));
  float safe = value / max(abs(raw), 0.001);
  float phase = fract(u_time * 0.01);
  for (int step = LAST_STEP; step >= 0; --step) {
    safe += direction.x;
  }
  fragColor = vec4(safe + phase + FlutterFragCoord().x);
}
