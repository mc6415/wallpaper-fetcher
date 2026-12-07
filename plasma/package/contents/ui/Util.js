.pragma library

// A path or URL from the settings as a URL. Paths are encoded piece by
// piece, so names with spaces, # or ? still load.
function toUrl(source) {
    if (!source)
        return "";
    if (/^[a-z][a-z0-9+.-]*:/i.test(source))
        return source;
    return "file://" + source.split("/").map(encodeURIComponent).join("/");
}
