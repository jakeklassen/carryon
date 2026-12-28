#!/usr/bin/env bash
# Makes the installer and update packages of a version, with vpk (Velopack).
# Takes the version and the folder to put them in. Needs target/Carryon.app on
# a Mac, from scripts/package-mac.sh, and publish/ on Windows.
set -euo pipefail

version=${1:?the version}
out=${2:?the folder for the packages}
cd "$(dirname "$0")/.."

common=(--packId Carryon --packVersion "$version" --packTitle Carryon
  --packAuthors Carryon --mainExe "carryon$([ "$(uname)" = Darwin ] || echo .exe)"
  --delta None --outputDir "$out")
if [ "$(uname)" = Darwin ]; then
  # Signed without an identity. An installer signed that way is blocked just
  # like the app, so there is only the zip.
  vpk pack "${common[@]}" --packDir target/Carryon.app --channel osx \
    --icon crates/carryon/assets/carryon.icns --signAppIdentity - --noInst
else
  # A tray app: a Start menu shortcut, and none on the desktop.
  vpk pack "${common[@]}" --packDir publish --channel win \
    --icon crates/carryon/assets/carryon.ico --shortcuts StartMenuRoot
fi
