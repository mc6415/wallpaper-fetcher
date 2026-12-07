// A scene's sounds, as the renderer lists them (SceneView.sounds), under
// the plugin's volume and mute, and paused with the scene. Separate from
// SceneSurface.qml so that without QtMultimedia a scene still shows.
//
// Modes, as Wallpaper Engine has them: "loop" plays the files in order,
// over and over; "random" the same, shuffled; "single" plays them once.
//
// Scripts play, pause and stop sounds as the scene runs: the renderer sends
// the list again with each sound's "state" (playing, paused or stopped) and
// "starts", which grows each time a script starts it from the beginning.
// The list keeps its length, so the tracks here stay (and keep playing);
// only what changed is followed.
import QtQuick
import QtMultimedia
import "Util.js" as Util

Item {
    id: root
    property var sounds: []
    property var config
    property bool paused: false

    Repeater {
        // A count, not the list: a new list of the same length keeps the
        // tracks.
        model: root.sounds.length

        Item {
            id: track
            required property int index
            readonly property var entry: root.sounds[index] || ({})
            // Plain values, which only signal when they change.
            readonly property string fileList: JSON.stringify(entry.files || [])
            readonly property var files: JSON.parse(fileList)
            readonly property string mode: entry.mode || "loop"
            readonly property real level: entry.volume === undefined ? 1 : entry.volume
            readonly property string wanted: entry.state || "playing"
            readonly property int starts: entry.starts || 0
            property int current: first()
            property bool finished: false

            function first() {
                return mode === "random" && files.length > 1 ? Math.floor(Math.random() * files.length) : 0;
            }

            function next() {
                if (mode === "single") {
                    if (current + 1 < files.length)
                        current++;
                    else
                        finished = true;
                } else if (mode === "random" && files.length > 1) {
                    // Any other file, so one doesn't play twice in a row.
                    current = (current + 1 + Math.floor(Math.random() * (files.length - 1))) % files.length;
                } else if (files.length > 1) {
                    current = (current + 1) % files.length;
                }
            }

            function resume() {
                if (!root.paused && !finished && wanted === "playing" && player.source.toString().length > 0)
                    player.play();
            }

            // What scripts asked for: both may change at once, so they're
            // followed together, once.
            property int followed: 0
            onStartsChanged: Qt.callLater(follow)
            onWantedChanged: Qt.callLater(follow)
            function follow() {
                if (starts !== followed) {
                    // Started again: from the beginning.
                    followed = starts;
                    finished = false;
                    player.stop();
                    const was = current;
                    current = first();
                    // The same file: its source doesn't change, so play it here.
                    if (current === was)
                        resume();
                } else if (wanted === "playing") {
                    resume();
                } else if (wanted === "paused") {
                    player.pause();
                } else {
                    player.stop();
                }
            }

            MediaPlayer {
                id: player
                source: track.files.length > 0 ? Util.toUrl(track.files[track.current]) : ""
                // One file that repeats: let the player loop it without a gap.
                loops: track.files.length === 1 && track.mode !== "single" ? MediaPlayer.Infinite : 1
                audioOutput: AudioOutput {
                    muted: root.config ? root.config.Muted || root.config.Silent : true
                    volume: (root.config ? root.config.Volume / 100 : 1) * track.level
                }
                onSourceChanged: track.resume()
                onMediaStatusChanged: if (mediaStatus === MediaPlayer.EndOfMedia) track.next()
                onErrorOccurred: (error, message) => console.warn("wallpaper-fetcher: sound", source, message)
            }

            Connections {
                target: root
                function onPausedChanged() {
                    if (root.paused)
                        player.pause();
                    else
                        track.resume();
                }
            }

            Component.onCompleted: {
                followed = starts;
                resume();
            }
        }
    }
}
