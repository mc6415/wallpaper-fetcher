import QtQuick
import QtMultimedia
import "Util.js" as Util

Item {
    id: surface
    property var config
    property bool paused: false
    readonly property bool ready: player.position > 0
    readonly property string error: player.errorString

    MediaPlayer {
        id: player
        source: surface.config ? Util.toUrl(surface.config.Source) : ""
        loops: MediaPlayer.Infinite
        videoOutput: output
        audioOutput: AudioOutput {
            muted: surface.config ? surface.config.Muted || surface.config.Silent : true
            volume: surface.config ? surface.config.Volume / 100 : 1
        }
        onSourceChanged: if (source.toString().length > 0 && !surface.paused) play()
    }

    onPausedChanged: paused ? player.pause() : player.play()

    VideoOutput {
        id: output
        anchors.fill: parent
        fillMode: !surface.config || surface.config.FillMode === Image.PreserveAspectCrop ? VideoOutput.PreserveAspectCrop
                : surface.config.FillMode === Image.Stretch ? VideoOutput.Stretch
                : VideoOutput.PreserveAspectFit
    }
}
