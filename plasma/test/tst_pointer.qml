// PointerWatcher sees the pointer over the desktop without taking it from
// the icon view on top of the wallpaper. Run with:
//   QT_QPA_PLATFORM=offscreen /usr/lib/qt6/bin/qmltestrunner -input plasma/test/tst_pointer.qml
import QtQuick
import QtTest
import "../package/contents/ui"

Item {
    id: root
    width: 400; height: 300

    // The wallpaper, offset as it might be inside a containment.
    Item {
        id: wallpaper
        x: 20; y: 10; width: 360; height: 280
        property var moves: []
        PointerWatcher {
            root: root
            target: wallpaper
            onMoved: (x, y, down) => wallpaper.moves.push([x, y, down])
        }
    }
    // A stand-in for the desktop's icon view (FolderView.qml): a
    // desktop-wide MouseArea with hover, and icons with their own.
    MouseArea {
        id: folder
        anchors.fill: parent
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        property int presses: 0
        property int releases: 0
        property point hovered: Qt.point(-1, -1)
        onPressed: presses++
        onReleased: releases++
        onPositionChanged: mouse => hovered = Qt.point(mouse.x, mouse.y)
        MouseArea { id: icon; x: 100; y: 60; width: 50; height: 50; hoverEnabled: true }
    }

    TestCase {
        name: "pointer"
        when: windowShown

        function last() { return wallpaper.moves[wallpaper.moves.length - 1]; }

        function test_hover_reaches_both() {
            wallpaper.moves = [];
            mouseMove(root, 10, 10);
            mouseMove(root, 300, 200);
            wait(20);
            compare(folder.hovered, Qt.point(300, 200));
            compare(last(), [280, 190, false]);
            // Over an icon: it still lights up, and we still hear.
            mouseMove(root, 120, 80);
            wait(20);
            verify(icon.containsMouse);
            compare(last(), [100, 70, false]);
        }

        function test_presses_reach_both() {
            wallpaper.moves = [];
            const before = folder.presses;
            mousePress(root, 200, 150);
            compare(last(), [180, 140, true]);
            mouseMove(root, 250, 160);
            compare(last(), [230, 150, true]);
            mouseRelease(root, 250, 160);
            wait(20);
            compare(folder.presses, before + 1);
            compare(folder.releases, before + 1);
            compare(last(), [230, 150, false]);
        }
    }
}
