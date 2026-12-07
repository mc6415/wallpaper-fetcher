import QtQuick
import QtWebEngine
import "Util.js" as Util

WebEngineView {
    id: view
    property var config
    property bool paused: false
    property bool ready: false
    property string error: ""
    // The user's values for the page's properties (a JSON object), over
    // project.json's.
    readonly property string userProperties: config && config.Properties ? config.Properties : ""
    property var injected: null

    url: config ? Util.toUrl(config.Source) : ""
    backgroundColor: "black"
    audioMuted: config ? config.Muted || config.Silent : true
    settings.localContentCanAccessFileUrls: true
    settings.playbackRequiresUserGesture: false
    settings.showScrollBars: false

    // Wallpaper Engine tells pages through their listener; most stop
    // animating.
    onPausedChanged: runJavaScript("var l = window.wallpaperPropertyListener; if (l && typeof l.setPaused === 'function') l.setPaused(" + paused + ");")

    function parsedProperties() {
        try {
            const p = JSON.parse(userProperties || "{}");
            return p !== null && typeof p === "object" && !Array.isArray(p) ? p : {};
        } catch (e) {
            console.warn("wallpaper-fetcher: ignoring user properties that aren't JSON: " + e);
            return {};
        }
    }

    // For web-api.js, before the page's own scripts: kept current, so a
    // reload gets the latest.
    function injectProperties() {
        if (injected)
            userScripts.remove(injected);
        const s = WebEngine.script();
        s.name = "wallpaper-fetcher-properties";
        s.sourceCode = "window.__wallpaperFetcherProperties = " + JSON.stringify(parsedProperties()) + ";";
        s.injectionPoint = WebEngineScript.DocumentCreation;
        s.worldId = WebEngineScript.MainWorld;
        userScripts.insert(s);
        injected = s;
    }

    // Changed while the page runs: told straight away, as Wallpaper Engine
    // tells pages. web-api.js sends every value, the author's under the
    // user's, so one the user reset goes back to the author's.
    onUserPropertiesChanged: {
        injectProperties();
        runJavaScript("window.__wallpaperFetcherProperties = " + JSON.stringify(parsedProperties()) + ";"
            + " if (typeof window.__wallpaperFetcherApplyProperties === 'function') window.__wallpaperFetcherApplyProperties();");
    }

    Component.onCompleted: {
        injectProperties();
        const api = WebEngine.script();
        api.name = "wallpaper-engine-api";
        api.sourceUrl = Qt.resolvedUrl("web-api.js");
        api.injectionPoint = WebEngineScript.DocumentCreation;
        api.worldId = WebEngineScript.MainWorld;
        userScripts.insert(api);
    }

    onLoadingChanged: request => {
        if (request.status === WebEngineView.LoadSucceededStatus) {
            ready = true;
            error = "";
        } else if (request.status === WebEngineView.LoadFailedStatus) {
            error = request.errorString;
        }
    }
}
