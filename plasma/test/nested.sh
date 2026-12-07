#!/bin/sh
# Shows a wallpaper with our Plasma plugin in a throwaway Plasma session and
# saves a screenshot, without touching the desktop you're on.
#
#   plasma/test/nested.sh KIND SOURCE [IMAGE] [OUT.png]
#
#   KIND    image, video, web or scene
#   SOURCE  the file, URL or Wallpaper Engine project folder
#   IMAGE   the still to show under it (optional)
#   OUT     where to save the screenshot (default: nested.png in the work dir)
#
# THEN=SOURCE in the environment switches the desktop to that (same KIND)
# after the screenshot, as the app switches wallpapers, and takes another:
# OUT with -then before .png. CONFIG='{"Key": value, ...}' adds plugin
# settings (main.xml), such as {"AudioResponse": false}.
#
# What it does:
# - builds the package (plasma/build.sh) and, for scenes, uses the renderer
#   from renderer/target/release (build it first with cargo build --release);
# - starts a nested KWin with a virtual 1280×720 screen (nothing appears on
#   your screens, and it works with them asleep) on a private D-Bus session;
# - runs plasmashell there with its own config, data and cache folders, so
#   your Plasma settings are neither read nor written;
# - switches its desktop to our plugin with the same scripting call the app
#   uses, waits, and takes a screenshot with Spectacle;
# - saves plasmashell's audio streams then (from pactl list sink-inputs) to
#   streams.log in the work dir: the plugin starts muted, so nothing is heard;
# - kills whatever was started on the private bus (portals, kdeconnectd,
#   the renderer...), which would otherwise outlive it.
#
# The renderer it starts uses the normal socket path, so don't run this while
# the real desktop uses our plugin for a scene.
set -eu

[ $# -ge 2 ] || { sed -n 2,14p "$0"; exit 2; }
kind=$1
source=$2
image=${3:-}
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/wallpaper-fetcher-nested.XXXXXX")
out=${4:-$work/nested.png}
renderer="$repo/renderer/target/release/wallpaper-fetcher-renderer"
plugin=dev.mcoombes.wallpaperfetcher

mkdir -p "$work/config" "$work/data/plasma/wallpapers" "$work/cache" "$work/state"
"$repo/plasma/build.sh" "$work/data/plasma/wallpapers/$plugin" >/dev/null

json() { python3 -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$1"; }
cat > "$work/set.js" <<EOF
var plugin = "$plugin";
var ds = desktops();
for (var i = 0; i < ds.length; i++) {
  var d = ds[i];
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  d.writeConfig("Kind", $(json "$kind"));
  d.writeConfig("Source", $(json "$source"));
  d.writeConfig("Image", $(json "$image"));
  d.writeConfig("Renderer", $(json "$renderer"));
  d.writeConfig("ShowDiagnostics", true);
  var extra = ${CONFIG:-{\}};
  for (var key in extra) d.writeConfig(key, extra[key]);
  if (d.wallpaperPlugin != plugin) d.wallpaperPlugin = plugin;
}
EOF

then=${THEN:-}
then_out="${out%.png}-then.png"
cat > "$work/then.js" <<EOF
var ds = desktops();
for (var i = 0; i < ds.length; i++) {
  ds[i].currentConfigGroup = ["Wallpaper", "$plugin", "General"];
  ds[i].writeConfig("Source", $(json "$then"));
}
EOF

cat > "$work/session.sh" <<EOF
#!/bin/sh
echo "\$DBUS_SESSION_BUS_ADDRESS" > "$work/bus"
export XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" XDG_STATE_HOME="$work/state"
export QT_FORCE_STDERR_LOGGING=1 QT_QPA_PLATFORMTHEME=generic QT_LOGGING_RULES="wescene.view.debug=true;js.info=true"
plasmashell --no-respawn > "$work/plasmashell.log" 2>&1 &
shell=\$!
sleep 10
qdbus6 org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell.evaluateScript "\$(cat "$work/set.js")" > "$work/eval.log" 2>&1
sleep 12
# Read-only: plasmashell's audio streams (scene sounds, videos), for
# checking. Only plasmashell's: other programs' are none of our business.
pactl list sink-inputs 2>/dev/null | awk '/^Sink Input #/ { if (b ~ /plasmashell/) printf "%s", b; b = "" } { b = b \$0 "\\n" } END { if (b ~ /plasmashell/) printf "%s", b }' > "$work/streams.log" || true
spectacle -b -n -f -o "$out" > "$work/spectacle.log" 2>&1
sleep 2
if [ -n "$then" ]; then
  qdbus6 org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell.evaluateScript "\$(cat "$work/then.js")" >> "$work/eval.log" 2>&1
  sleep 12
  spectacle -b -n -f -o "$then_out" >> "$work/spectacle.log" 2>&1
  sleep 2
fi
kill \$shell
EOF
chmod +x "$work/session.sh"

env -u DISPLAY timeout 90 dbus-run-session -- kwin_wayland --virtual --socket "wf-nested-$$" \
    --width 1280 --height 720 --no-lockscreen --no-global-shortcuts \
    --exit-with-session "$work/session.sh" > "$work/kwin.log" 2>&1 || true

# Everything started on the private bus carries its address.
bus=$(sed -n 's/^unix:path=\([^,]*\).*/\1/p' "$work/bus" 2>/dev/null || true)
if [ -n "$bus" ]; then
    for pid in $(pgrep -u "$(id -u)" .); do
        if { tr '\0' '\n' < "/proc/$pid/environ"; } 2>/dev/null | grep -q "^DBUS_SESSION_BUS_ADDRESS=unix:path=$bus"; then
            kill "$pid" 2>/dev/null || true
        fi
    done
fi

grep -E '^(SceneView|js:)|wescene.view: (started|connected)' "$work/plasmashell.log" | head -20 || true
if [ -f "$out" ]; then
    echo "screenshot: $out"
else
    echo "no screenshot; logs in $work" >&2
    exit 1
fi
