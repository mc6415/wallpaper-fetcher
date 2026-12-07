// A Wallpaper Engine scene, drawn by wallpaper-fetcher-renderer and shown
// through our compiled module, which sits in this folder as WeScene/.
import QtQuick
import "WeScene"

SceneView {
    id: view
    property var config
    readonly property bool ready: framesShown > 0

    project: config ? config.Source : ""
    fps: config ? config.Fps : 30
    audioResponse: config ? config.AudioResponse : false
    properties: config ? config.Properties : ""
    renderer: config ? config.Renderer : ""

    // Where the pointer is, for parallax and the scene's pointer effects.
    PointerWatcher {
        root: view.Window.window ? view.Window.window.contentItem : null
        target: view
        onMoved: (x, y, down) => view.setPointer(x, y, down)
    }

    // The scene's own sounds, when this screen is the one that plays them.
    Loader {
        active: view.sounds.length > 0
        source: "SceneSounds.qml"
        onLoaded: {
            item.sounds = Qt.binding(() => view.sounds);
            item.config = Qt.binding(() => view.config);
            item.paused = Qt.binding(() => view.paused);
        }
        onStatusChanged: if (status === Loader.Error) console.warn("wallpaper-fetcher: no sound for scenes (QtMultimedia missing?)")
    }
}
