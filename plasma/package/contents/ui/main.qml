// The Wallpaper Fetcher wallpaper: a still image, with a video, web page or
// Wallpaper Engine scene over it once that is playing.
//
// Each moving kind lives in its own file behind a Loader, so a missing Qt
// module (QtMultimedia, QtWebEngine, or our WeScene module failing to load
// into this Qt) only stops that kind, and the still stays up.
import QtQuick
import org.kde.plasma.plasmoid
import "Util.js" as Util

WallpaperItem {
    id: root

    readonly property var cfg: root.configuration
    readonly property string kind: cfg.Kind
    // The lock screen loads wallpapers too; it gets the still only.
    readonly property bool lockScreen: Qt.application.name === "kscreenlocker_greet"

    Rectangle {
        anchors.fill: parent
        color: "black"
    }

    // Under the still, and always visible: the scene graph doesn't update
    // invisible items, so a hidden scene would never get its first frame.
    Loader {
        id: live
        anchors.fill: parent
        active: !root.lockScreen && cfg.Source.length > 0
        source: root.kind === "video" ? "VideoSurface.qml"
              : root.kind === "web" ? "WebSurface.qml"
              : root.kind === "scene" ? "SceneSurface.qml"
              : ""
        onLoaded: {
            item.config = Qt.binding(() => root.configuration);
            item.paused = Qt.binding(() => coveredWatcher.item ? coveredWatcher.item.covered : false);
        }
    }

    Loader {
        id: coveredWatcher
        active: live.active && cfg.PauseWhenCovered
        source: "CoveredWatcher.qml"
        onLoaded: item.screenGeometry = Qt.binding(() => Qt.rect(Screen.virtualX, Screen.virtualY, Screen.width, Screen.height))
    }

    Image {
        id: still
        anchors.fill: parent
        source: Util.toUrl(cfg.Image.length > 0 ? cfg.Image : (root.kind === "image" ? cfg.Source : ""))
        fillMode: cfg.FillMode
        asynchronous: true
        cache: false
        sourceSize: Qt.size(root.width * Screen.devicePixelRatio, root.height * Screen.devicePixelRatio)
        // Covers the moving wallpaper until its first frame, then fades out.
        opacity: live.item && live.item.ready ? 0 : 1
        visible: opacity > 0
        Behavior on opacity {
            NumberAnimation { duration: 400 }
        }
    }

    Loader {
        anchors { top: parent.top; left: parent.left; margins: 12 }
        active: cfg.ShowDiagnostics
        sourceComponent: Rectangle {
            width: text.implicitWidth + 16
            height: text.implicitHeight + 12
            color: Qt.rgba(0, 0, 0, 0.6)
            radius: 6
            Text {
                id: text
                x: 8; y: 6
                color: "white"
                font.family: "monospace"
                text: {
                    const states = ["null", "ready", "loading", "error"];
                    let s = root.kind + ": " + cfg.Source;
                    s += "\nsurface: " + states[live.status] + (live.item && live.item.ready ? ", playing" : "")
                         + (live.item && live.item.paused ? ", paused (covered)" : "");
                    if (live.item && live.item.error)
                        s += "\nerror: " + live.item.error;
                    if (live.item && live.item.framesShown !== undefined)
                        s += "\nframes: " + live.item.framesShown;
                    s += "\n" + Math.round(root.width * Screen.devicePixelRatio) + "×" + Math.round(root.height * Screen.devicePixelRatio) + " px";
                    return s;
                }
            }
        }
    }
}
