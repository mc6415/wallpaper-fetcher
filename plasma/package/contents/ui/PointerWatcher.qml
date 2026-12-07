// Watches the pointer over a window without taking it from anything there,
// and reports it in `target`'s coordinates.
//
// The desktop's icon view lies over the wallpaper and takes hover and
// clicks, so the handlers go where they see them without taking them:
// - hover: on `root` (the window's content item), an ancestor of both, which
//   hears of hover over its children;
// - the left button: on an empty item above everything, whose PointHandler
//   only watches. A HoverHandler there would take hover from the icons, so
//   it stays on the ancestor.
// plasma/test/tst_pointer.qml checks this against a stand-in icon view.
import QtQuick

QtObject {
    id: watcher
    property Item root: null
    property Item target: null
    // x, y in target's coordinates; down: the left button.
    signal moved(real x, real y, bool down)

    property var hover: null
    property var overlay: null
    property point last: Qt.point(-1, -1)

    onRootChanged: attach()
    Component.onDestruction: detach()

    function detach() {
        if (hover) hover.destroy();
        if (overlay) overlay.destroy();
        hover = null;
        overlay = null;
    }

    function report(position, down) {
        if (!root || !target) return;
        last = position;
        const p = target.mapFromItem(root, position.x, position.y);
        moved(p.x, p.y, down);
    }

    function attach() {
        detach();
        if (!root) return;
        const h = Qt.createQmlObject('import QtQuick; HoverHandler {}', root, "pointerHover");
        const o = Qt.createQmlObject(
            'import QtQuick; Item { anchors.fill: parent; z: 1000000; property alias points: points; PointHandler { id: points; acceptedButtons: Qt.LeftButton } }',
            root, "pointerOverlay");
        h.pointChanged.connect(() => { if (h.hovered) watcher.report(h.point.position, o.points.active); });
        // While a button is down, hover stops: the press handler follows.
        o.points.pointChanged.connect(() => { if (o.points.active) watcher.report(o.points.point.position, true); });
        o.points.activeChanged.connect(() => {
            // On release the point may already be cleared: keep where it was.
            const at = o.points.active ? o.points.point.position : watcher.last;
            if (at.x >= 0) watcher.report(at, o.points.active);
        });
        hover = h;
        overlay = o;
    }
}
