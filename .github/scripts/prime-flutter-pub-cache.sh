#!/usr/bin/env bash
# Fetch the dependencies of the package that the slow analyzer trial creates offline.
set -euo pipefail

package_dir=$(mktemp -d)
trap 'rm -r -- "$package_dir"' EXIT
cp crates/tinker_svg/tests/flutter_analyzer/pubspec.yaml "$package_dir/pubspec.yaml"

(
  cd "$package_dir"
  export CI=true FLUTTER_SUPPRESS_ANALYTICS=true
  if [[ ${RUNNER_OS:-} == Windows ]]; then
    # Use the SDK's Windows launcher and keep Git Bash from rewriting the cmd switches.
    MSYS2_ARG_CONV_EXCL='*' cmd.exe /D /C 'flutter.bat pub get'
  else
    flutter pub get
  fi
)
