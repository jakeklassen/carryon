#!/usr/bin/env bash
# Installs the packages in a folder, then sees the installed app find, download
# and apply a newer version. For a build machine: it installs Carryon for real.
# Takes the folder with the packages.
set -euo pipefail

packages=$(cd "${1:?the folder with the packages}" && pwd)
cd "$(dirname "$0")/.."
newer=99.0.0
feed=$PWD/target/update-test
rm -rf "$feed"
scripts/pack.sh "$newer" "$feed"
export CARRYON_DATA_DIR=$PWD/target/update-test-data

if [ "$(uname)" = Darwin ]; then
  export CARRYON_UPDATE_SOURCE=$feed
  place=$(mktemp -d)
  ditto -x -k "$packages"/Carryon-osx-Portable.zip "$place"
  app=$place/Carryon.app
  codesign --verify --strict --deep "$app"
  downloads=$HOME/Library/Caches/velopack/Carryon/packages
  start() { "$app/Contents/MacOS/carryon" & }
  stop() { pkill -x carryon || true; }
  version() { cat "$app"/Contents/{MacOS,Resources}/sq.version 2>/dev/null || true; }
else
  CARRYON_UPDATE_SOURCE=$(cygpath -w "$feed")
  CARRYON_DATA_DIR=$(cygpath -w "$CARRYON_DATA_DIR")
  export CARRYON_UPDATE_SOURCE CARRYON_DATA_DIR
  "$packages"/Carryon-win-Setup.exe --silent
  place=$(cygpath -u "$LOCALAPPDATA")/Carryon
  downloads=$place/packages
  start() { "$place/current/carryon.exe" & }
  stop() { taskkill //F //IM carryon.exe > /dev/null 2>&1 || true; }
  version() { cat "$place/current/sq.version" 2>/dev/null || true; }
fi

# Setup may have started it, without the test's settings.
sleep 3
stop
wait_for() {
  for _ in $(seq 60); do
    if "$@"; then return 0; fi
    sleep 1
  done
  echo "gave up waiting for: $*"
  ls -la "$downloads" || true
  version
  return 1
}
has_downloaded() { compgen -G "$downloads/Carryon-$newer*-full.nupkg" > /dev/null; }
is_newer() { version | grep -q "<version>$newer</version>"; }

if is_newer; then echo "it is the newer version already"; exit 1; fi
start
wait_for has_downloaded
# It is complete once it has its final name. The next start applies it.
stop
sleep 2
start
wait_for is_newer
sleep 5
if [ "$(uname)" = Darwin ]; then
  codesign --verify --strict --deep "$app"
  pgrep -x carryon
else
  tasklist | grep -i carryon.exe
fi
stop
echo "updated to $newer, and it runs"
