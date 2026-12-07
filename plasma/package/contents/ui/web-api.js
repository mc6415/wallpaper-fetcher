// Wallpaper Engine's web wallpaper API, as far as pages need it to start.
// Injected into every page before its own scripts run (see WebSurface.qml).
//
// - wallpaperPropertyListener.applyUserProperties gets the item's project.json
//   values on load, the way Wallpaper Engine sends them, with the user's own
//   (window.__wallpaperFetcherProperties, from WebSurface.qml) over them,
//   and all of them again whenever the user's change.
// - Audio listeners get silence (128 zeros, 30 times a second) until the
//   real spectrum is wired up.
// - The media listeners (now playing, thumbnails) are accepted and never
//   called.
(function () {
    "use strict";
    var audioListeners = [];
    window.wallpaperRegisterAudioListener = function (callback) {
        if (typeof callback === "function")
            audioListeners.push(callback);
    };
    var silence = new Array(128).fill(0);
    setInterval(function () {
        for (var i = 0; i < audioListeners.length; i++) {
            try { audioListeners[i](silence); } catch (e) { console.error(e); }
        }
    }, 1000 / 30);

    ["wallpaperRegisterMediaStatusListener", "wallpaperRegisterMediaPropertiesListener",
     "wallpaperRegisterMediaThumbnailListener", "wallpaperRegisterMediaPlaybackListener",
     "wallpaperRegisterMediaTimelineListener"].forEach(function (name) {
        window[name] = function () {};
    });
    window.wallpaperRequestRandomFileForProperty = function () {};

    function userProperties() {
        try {
            var request = new XMLHttpRequest();
            request.open("GET", "project.json", false);
            request.overrideMimeType("application/json");
            request.send();
            var properties = (JSON.parse(request.responseText).general || {}).properties || {};
            var out = {};
            Object.keys(properties).forEach(function (key) {
                out[key] = { value: properties[key].value };
            });
            var own = window.__wallpaperFetcherProperties || {};
            Object.keys(own).forEach(function (key) {
                out[key] = { value: own[key] };
            });
            return out;
        } catch (e) {
            console.warn("wallpaper fetcher: no project.json properties: " + e);
            return {};
        }
    }

    // For WebSurface.qml when the user's values change while the page runs:
    // all of them again, the author's included, so a reset reaches the page.
    window.__wallpaperFetcherApplyProperties = function () {
        var listener = window.wallpaperPropertyListener;
        if (listener && typeof listener.applyUserProperties === "function")
            listener.applyUserProperties(userProperties());
    };

    var applied = false;
    function apply() {
        var listener = window.wallpaperPropertyListener;
        if (applied || !listener)
            return;
        applied = true;
        if (typeof listener.applyGeneralProperties === "function")
            listener.applyGeneralProperties({ fps: 30 });
        if (typeof listener.applyUserProperties === "function") {
            var properties = userProperties();
            console.info("wallpaper fetcher: applying " + Object.keys(properties).length + " properties");
            listener.applyUserProperties(properties);
        }
        if (typeof listener.setPaused === "function")
            listener.setPaused(false);
    }
    document.addEventListener("DOMContentLoaded", apply);
    window.addEventListener("load", apply);
})();
