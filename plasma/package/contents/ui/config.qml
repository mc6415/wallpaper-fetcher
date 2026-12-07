import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

ColumnLayout {
    property string cfg_Kind
    property string cfg_Source
    property bool cfg_ShowDiagnostics

    QQC2.Label {
        Layout.fillWidth: true
        wrapMode: Text.WordWrap
        text: "This wallpaper is chosen in Wallpaper Fetcher."
    }
    QQC2.Label {
        Layout.fillWidth: true
        wrapMode: Text.WrapAnywhere
        opacity: 0.7
        text: cfg_Kind + ": " + (cfg_Source || "nothing yet")
    }
    QQC2.CheckBox {
        text: "Show diagnostics"
        checked: cfg_ShowDiagnostics
        onToggled: cfg_ShowDiagnostics = checked
    }
    Item { Layout.fillHeight: true }
}
