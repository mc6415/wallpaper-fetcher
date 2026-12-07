// Whether a maximised or full-screen window covers this screen, on the
// current virtual desktop and activity. "Peek at Desktop" uncovers it.
// The same TasksModel setup as Waywallen's plugin.
import QtQuick
import org.kde.taskmanager as TaskManager
import org.kde.kwindowsystem

Item {
    id: watcher

    // This screen in global coordinates (Screen.virtualX and so on).
    property rect screenGeometry
    readonly property bool covered: anyCovering && !KWindowSystem.showingDesktop
    property bool anyCovering: false

    TaskManager.ActivityInfo { id: activityInfo }
    TaskManager.VirtualDesktopInfo { id: desktopInfo }

    TaskManager.TasksModel {
        id: tasks
        groupMode: TaskManager.TasksModel.GroupDisabled
        filterByVirtualDesktop: true
        virtualDesktop: desktopInfo.currentDesktop
        filterByScreen: true
        screenGeometry: watcher.screenGeometry
        onDataChanged: watcher.update()
        onCountChanged: watcher.update()
    }

    Component.onCompleted: update()
    onScreenGeometryChanged: update()

    function update() {
        let covering = false;
        const activity = activityInfo.currentActivity;
        for (let i = 0; i < tasks.count && !covering; i++) {
            const index = tasks.makeModelIndex(i);
            const role = name => tasks.data(index, TaskManager.AbstractTasksModel[name]);
            if (role("IsWindow") !== true || role("IsMinimized") === true)
                continue;
            // Windows that list activities, none of them this one.
            const activities = role("Activities");
            if (activities && activities.length && activities.indexOf(activity) === -1)
                continue;
            covering = role("IsMaximized") === true || role("IsFullScreen") === true;
        }
        anyCovering = covering;
    }
}
