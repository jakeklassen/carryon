#!/bin/sh
# Makes target/Carryon.app from a release build. Takes the folder with the helpers, laid out as <target>/carryon-helper.
set -eu

helpers=${1:?the folder with the helpers}
cd "$(dirname "$0")/.."
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
app=target/Carryon.app

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/carryon "$app/Contents/MacOS/"
cp crates/carryon/assets/carryon.icns "$app/Contents/Resources/"
cp -R "$helpers" "$app/Contents/Resources/helpers"
sed "s/@VERSION@/$version/" crates/carryon/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# Apple silicon runs nothing unsigned. "-" signs it without an identity.
# scripts/pack.sh signs it again, after adding the updater.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
