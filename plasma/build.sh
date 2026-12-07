#!/bin/sh
# Builds the Plasma wallpaper package with our compiled QML module in it.
#
#   plasma/build.sh [OUT_DIR]
#
# OUT_DIR (default plasma/build/dev.mcoombes.wallpaperfetcher) is a complete
# package, ready to copy to ~/.local/share/plasma/wallpapers/.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
build="$here/build"
out=${1:-"$build/dev.mcoombes.wallpaperfetcher"}
# QT_ROOT_DIR: a Qt installed outside the system's, as CI does (the oldest
# Qt that Plasma 6 runs on, so the module loads into every newer one).
cmake -S "$here/module" -B "$build/module" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    ${QT_ROOT_DIR:+-DCMAKE_PREFIX_PATH="$QT_ROOT_DIR"} >/dev/null
cmake --build "$build/module"
rm -rf "$out"
mkdir -p "$out"
cp -r "$here/package/." "$out/"
mkdir -p "$out/contents/ui/WeScene"
cp "$build/module/WeScene/qmldir" "$build/module/WeScene/libwescene.so" "$build/module/WeScene/wescene.qmltypes" "$out/contents/ui/WeScene/"
echo "$out"
