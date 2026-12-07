// SceneScript's world, for werender::script: Wallpaper Engine's script API
// as far as the renderer supports it. Rust calls __setup, __addScript and
// __frame, and reads __state back each frame.
//
// Native functions from Rust: __log(text), __problem(text), __uses(what).

'use strict';

const __isNum = (v) => typeof v === 'number';
function __parts(s) {
    return String(s).split(/[\s,]+/).filter((p) => p.length > 0).map(Number);
}

class Vec2 {
    constructor(x, y) {
        if (x === undefined) { this.x = 0; this.y = 0; }
        else if (typeof x === 'string') { const p = __parts(x); this.x = p[0] || 0; this.y = p[1] || 0; }
        else if (typeof x === 'object' && x !== null) { this.x = x.x || 0; this.y = x.y || 0; }
        else if (y === undefined) { this.x = x; this.y = x; }
        else { this.x = x; this.y = y; }
    }
    static __of(v) { return __isNum(v) ? new Vec2(v) : v; }
    copy() { return new Vec2(this.x, this.y); }
    length() { return Math.hypot(this.x, this.y); }
    lengthSqr() { return this.x * this.x + this.y * this.y; }
    distance(o) { return this.subtract(o).length(); }
    distanceSqr(o) { return this.subtract(o).lengthSqr(); }
    normalize() { const l = this.length(); return l > 0 ? new Vec2(this.x / l, this.y / l) : new Vec2(0, 0); }
    negate() { return new Vec2(-this.x, -this.y); }
    add(v) { v = Vec2.__of(v); return new Vec2(this.x + v.x, this.y + v.y); }
    subtract(v) { v = Vec2.__of(v); return new Vec2(this.x - v.x, this.y - v.y); }
    multiply(v) { v = Vec2.__of(v); return new Vec2(this.x * v.x, this.y * v.y); }
    divide(v) { v = Vec2.__of(v); return new Vec2(this.x / v.x, this.y / v.y); }
    dot(v) { return this.x * v.x + this.y * v.y; }
    mix(o, a) { a = Vec2.__of(a); return new Vec2(this.x + (o.x - this.x) * a.x, this.y + (o.y - this.y) * a.y); }
    min(o) { return new Vec2(Math.min(this.x, o.x), Math.min(this.y, o.y)); }
    max(o) { return new Vec2(Math.max(this.x, o.x), Math.max(this.y, o.y)); }
    clamp(lo, hi) { lo = Vec2.__of(lo); hi = Vec2.__of(hi); return this.max(lo).min(hi); }
    abs() { return new Vec2(Math.abs(this.x), Math.abs(this.y)); }
    sign() { return new Vec2(Math.sign(this.x), Math.sign(this.y)); }
    round() { return new Vec2(Math.round(this.x), Math.round(this.y)); }
    floor() { return new Vec2(Math.floor(this.x), Math.floor(this.y)); }
    ceil() { return new Vec2(Math.ceil(this.x), Math.ceil(this.y)); }
    fract() { return this.subtract(this.floor()); }
    mod(v) { v = Vec2.__of(v); return new Vec2(this.x - v.x * Math.floor(this.x / v.x), this.y - v.y * Math.floor(this.y / v.y)); }
    step(e) { e = Vec2.__of(e); return new Vec2(this.x < e.x ? 0 : 1, this.y < e.y ? 0 : 1); }
    smoothStep(lo, hi) { lo = Vec2.__of(lo); hi = Vec2.__of(hi); return new Vec2(__smooth(lo.x, hi.x, this.x), __smooth(lo.y, hi.y, this.y)); }
    perpendicular() { return new Vec2(-this.y, this.x); }
    reflect(n) { const d = 2 * this.dot(n); return new Vec2(this.x - d * n.x, this.y - d * n.y); }
    project(v) { const l = v.lengthSqr(); return l > 0 ? v.multiply(this.dot(v) / l) : new Vec2(0, 0); }
    angle() { return Math.atan2(this.y, this.x) * 180 / Math.PI; }
    angleBetween(v) { return (Math.atan2(v.y, v.x) - Math.atan2(this.y, this.x)) * 180 / Math.PI; }
    rotate(deg) { const a = deg * Math.PI / 180, c = Math.cos(a), s = Math.sin(a); return new Vec2(this.x * c - this.y * s, this.x * s + this.y * c); }
    equals(o) { return Math.abs(this.x - o.x) < 1e-6 && Math.abs(this.y - o.y) < 1e-6; }
    isFinite() { return Number.isFinite(this.x) && Number.isFinite(this.y); }
    toString() { return `${this.x} ${this.y}`; }
}

class Vec3 {
    constructor(x, y, z) {
        if (x === undefined) { this.x = 0; this.y = 0; this.z = 0; }
        else if (typeof x === 'string') { const p = __parts(x); this.x = p[0] || 0; this.y = p[1] || 0; this.z = p[2] || 0; }
        else if (typeof x === 'object' && x !== null) { this.x = x.x || 0; this.y = x.y || 0; this.z = x.z || 0; }
        else if (y === undefined) { this.x = x; this.y = x; this.z = x; }
        else { this.x = x; this.y = y; this.z = z === undefined ? 0 : z; }
    }
    static __of(v) { return __isNum(v) ? new Vec3(v) : (v instanceof Vec2 ? new Vec3(v.x, v.y, 0) : v); }
    static fromSpherical(r, theta, phi) {
        const t = theta * Math.PI / 180, p = phi * Math.PI / 180;
        return new Vec3(r * Math.sin(t) * Math.sin(p), r * Math.cos(t), r * Math.sin(t) * Math.cos(p));
    }
    copy() { return new Vec3(this.x, this.y, this.z); }
    length() { return Math.hypot(this.x, this.y, this.z); }
    lengthSqr() { return this.x * this.x + this.y * this.y + this.z * this.z; }
    distance(o) { return this.subtract(o).length(); }
    distanceSqr(o) { return this.subtract(o).lengthSqr(); }
    normalize() { const l = this.length(); return l > 0 ? new Vec3(this.x / l, this.y / l, this.z / l) : new Vec3(0); }
    negate() { return new Vec3(-this.x, -this.y, -this.z); }
    add(v) { v = Vec3.__of(v); return new Vec3(this.x + v.x, this.y + v.y, this.z + v.z); }
    subtract(v) { v = Vec3.__of(v); return new Vec3(this.x - v.x, this.y - v.y, this.z - v.z); }
    multiply(v) { v = Vec3.__of(v); return new Vec3(this.x * v.x, this.y * v.y, this.z * v.z); }
    divide(v) { v = Vec3.__of(v); return new Vec3(this.x / v.x, this.y / v.y, this.z / v.z); }
    dot(v) { return this.x * v.x + this.y * v.y + this.z * v.z; }
    cross(v) { return new Vec3(this.y * v.z - this.z * v.y, this.z * v.x - this.x * v.z, this.x * v.y - this.y * v.x); }
    mix(o, a) { a = Vec3.__of(a); return new Vec3(this.x + (o.x - this.x) * a.x, this.y + (o.y - this.y) * a.y, this.z + (o.z - this.z) * a.z); }
    min(o) { o = Vec3.__of(o); return new Vec3(Math.min(this.x, o.x), Math.min(this.y, o.y), Math.min(this.z, o.z)); }
    max(o) { o = Vec3.__of(o); return new Vec3(Math.max(this.x, o.x), Math.max(this.y, o.y), Math.max(this.z, o.z)); }
    clamp(lo, hi) { return this.max(lo).min(hi); }
    abs() { return new Vec3(Math.abs(this.x), Math.abs(this.y), Math.abs(this.z)); }
    sign() { return new Vec3(Math.sign(this.x), Math.sign(this.y), Math.sign(this.z)); }
    round() { return new Vec3(Math.round(this.x), Math.round(this.y), Math.round(this.z)); }
    floor() { return new Vec3(Math.floor(this.x), Math.floor(this.y), Math.floor(this.z)); }
    ceil() { return new Vec3(Math.ceil(this.x), Math.ceil(this.y), Math.ceil(this.z)); }
    fract() { return this.subtract(this.floor()); }
    mod(v) { v = Vec3.__of(v); return new Vec3(this.x - v.x * Math.floor(this.x / v.x), this.y - v.y * Math.floor(this.y / v.y), this.z - v.z * Math.floor(this.z / v.z)); }
    step(e) { e = Vec3.__of(e); return new Vec3(this.x < e.x ? 0 : 1, this.y < e.y ? 0 : 1, this.z < e.z ? 0 : 1); }
    smoothStep(lo, hi) { lo = Vec3.__of(lo); hi = Vec3.__of(hi); return new Vec3(__smooth(lo.x, hi.x, this.x), __smooth(lo.y, hi.y, this.y), __smooth(lo.z, hi.z, this.z)); }
    reflect(n) { const d = 2 * this.dot(n); return this.subtract(n.multiply(d)); }
    refract(n, eta) {
        const d = this.dot(n), k = 1 - eta * eta * (1 - d * d);
        return k < 0 ? new Vec3(0) : this.multiply(eta).subtract(n.multiply(eta * d + Math.sqrt(k)));
    }
    project(v) { const l = v.lengthSqr(); return l > 0 ? v.multiply(this.dot(v) / l) : new Vec3(0); }
    angleBetween(v) { const l = this.length() * v.length(); return l > 0 ? Math.acos(Math.max(-1, Math.min(1, this.dot(v) / l))) * 180 / Math.PI : 0; }
    toSpherical() {
        const r = this.length();
        return new Vec3(r, r > 0 ? Math.acos(this.y / r) * 180 / Math.PI : 0, Math.atan2(this.x, this.z) * 180 / Math.PI);
    }
    equals(o) { return this.subtract(o).abs().max(new Vec3(0)).length() < 1e-6; }
    isFinite() { return Number.isFinite(this.x) && Number.isFinite(this.y) && Number.isFinite(this.z); }
    toString() { return `${this.x} ${this.y} ${this.z}`; }
}

class Vec4 {
    constructor(x, y, z, w) {
        if (x === undefined) { this.x = 0; this.y = 0; this.z = 0; this.w = 0; }
        else if (typeof x === 'string') { const p = __parts(x); this.x = p[0] || 0; this.y = p[1] || 0; this.z = p[2] || 0; this.w = p[3] || 0; }
        else if (typeof x === 'object' && x !== null) { this.x = x.x || 0; this.y = x.y || 0; this.z = x.z || 0; this.w = x.w || 0; }
        else if (y === undefined) { this.x = x; this.y = x; this.z = x; this.w = x; }
        else { this.x = x; this.y = y; this.z = z || 0; this.w = w || 0; }
    }
    static __of(v) { return __isNum(v) ? new Vec4(v) : v; }
    __map(f) { return new Vec4(f(this.x, 'x'), f(this.y, 'y'), f(this.z, 'z'), f(this.w, 'w')); }
    copy() { return new Vec4(this); }
    length() { return Math.hypot(this.x, this.y, this.z, this.w); }
    lengthSqr() { return this.dot(this); }
    distance(o) { return this.subtract(o).length(); }
    distanceSqr(o) { return this.subtract(o).lengthSqr(); }
    normalize() { const l = this.length(); return l > 0 ? this.divide(l) : new Vec4(0); }
    negate() { return this.__map((c) => -c); }
    add(v) { v = Vec4.__of(v); return this.__map((c, k) => c + v[k]); }
    subtract(v) { v = Vec4.__of(v); return this.__map((c, k) => c - v[k]); }
    multiply(v) { v = Vec4.__of(v); return this.__map((c, k) => c * v[k]); }
    divide(v) { v = Vec4.__of(v); return this.__map((c, k) => c / v[k]); }
    dot(v) { return this.x * v.x + this.y * v.y + this.z * v.z + this.w * v.w; }
    mix(o, a) { a = Vec4.__of(a); return this.__map((c, k) => c + (o[k] - c) * a[k]); }
    min(o) { return this.__map((c, k) => Math.min(c, o[k])); }
    max(o) { return this.__map((c, k) => Math.max(c, o[k])); }
    clamp(lo, hi) { lo = Vec4.__of(lo); hi = Vec4.__of(hi); return this.max(lo).min(hi); }
    abs() { return this.__map(Math.abs); }
    sign() { return this.__map(Math.sign); }
    round() { return this.__map(Math.round); }
    floor() { return this.__map(Math.floor); }
    ceil() { return this.__map(Math.ceil); }
    fract() { return this.__map((c) => c - Math.floor(c)); }
    mod(v) { v = Vec4.__of(v); return this.__map((c, k) => c - v[k] * Math.floor(c / v[k])); }
    step(e) { e = Vec4.__of(e); return this.__map((c, k) => (c < e[k] ? 0 : 1)); }
    smoothStep(lo, hi) { lo = Vec4.__of(lo); hi = Vec4.__of(hi); return this.__map((c, k) => __smooth(lo[k], hi[k], c)); }
    reflect(n) { return this.subtract(n.multiply(2 * this.dot(n))); }
    project(v) { const l = v.lengthSqr(); return l > 0 ? v.multiply(this.dot(v) / l) : new Vec4(0); }
    equals(o) { return this.subtract(o).length() < 1e-6; }
    isFinite() { return [this.x, this.y, this.z, this.w].every(Number.isFinite); }
    toString() { return `${this.x} ${this.y} ${this.z} ${this.w}`; }
}

function __smooth(lo, hi, v) {
    const t = Math.max(0, Math.min(1, (v - lo) / (hi - lo)));
    return t * t * (3 - 2 * t);
}

const __WEMath = Object.freeze({
    deg2rad: Math.PI / 180,
    rad2deg: 180 / Math.PI,
    smoothStep: __smooth,
    mix: (a, b, v) => a + (b - a) * v,
});

const __WEVector = Object.freeze({
    angleVector2: (deg) => new Vec2(Math.cos(deg * Math.PI / 180), Math.sin(deg * Math.PI / 180)),
    vectorAngle2: (v) => Math.atan2(v.y, v.x) * 180 / Math.PI,
});

const __WEColor = Object.freeze({
    rgb2hsv(c) {
        const max = Math.max(c.x, c.y, c.z), min = Math.min(c.x, c.y, c.z), d = max - min;
        let h = 0;
        if (d > 0) {
            if (max === c.x) h = ((c.y - c.z) / d) % 6;
            else if (max === c.y) h = (c.z - c.x) / d + 2;
            else h = (c.x - c.y) / d + 4;
            h /= 6;
            if (h < 0) h += 1;
        }
        return new Vec3(h, max > 0 ? d / max : 0, max);
    },
    hsv2rgb(c) {
        const h = ((c.x % 1) + 1) % 1 * 6, s = c.y, v = c.z;
        const i = Math.floor(h), f = h - i, p = v * (1 - s), q = v * (1 - s * f), t = v * (1 - s * (1 - f));
        return [new Vec3(v, t, p), new Vec3(q, v, p), new Vec3(p, v, t), new Vec3(p, q, v), new Vec3(t, p, v), new Vec3(v, p, q)][i % 6];
    },
    normalizeColor: (c) => new Vec3(c.x / 255, c.y / 255, c.z / 255),
    expandColor: (c) => new Vec3(c.x * 255, c.y * 255, c.z * 255),
});

globalThis.Vec2 = Vec2;
globalThis.Vec3 = Vec3;
globalThis.Vec4 = Vec4;
globalThis.__WEMath = __WEMath;
globalThis.__WEVector = __WEVector;
globalThis.__WEColor = __WEColor;

globalThis.shared = {};
globalThis.renderContext = {};
globalThis.console = {
    log: (...a) => __log(a.map(String).join(' ')),
    error: (...a) => __log(a.map(String).join(' ')),
};

class MediaPlaybackEvent {}
MediaPlaybackEvent.PLAYBACK_STOPPED = 0;
MediaPlaybackEvent.PLAYBACK_PLAYING = 1;
MediaPlaybackEvent.PLAYBACK_PAUSED = 2;
globalThis.MediaPlaybackEvent = MediaPlaybackEvent;

// Kept per scene; Wallpaper Engine keeps it on disk, which doesn't matter
// for what scripts use it for (counters, high scores).
const __storage = { screen: {}, global: {} };
globalThis.localStorage = {
    LOCATION_SCREEN: 'screen',
    LOCATION_GLOBAL: 'global',
    get: (k, l) => __storage[l || 'screen'][k],
    set: (k, v, l) => { __storage[l || 'screen'][k] = v; },
    delete: (k, l) => delete __storage[l || 'screen'][k],
    clear: (l) => { __storage[l || 'screen'] = {}; },
};

// Where the pointer is, updated each frame (`__frame`).
globalThis.input = {
    cursorWorldPosition: new Vec3(0),
    cursorScreenPosition: new Vec2(0),
    cursorLeftDown: false,
};

const __timers = [];
globalThis.engine = {
    frametime: 0,
    runtime: 0,
    timeOfDay: 0,
    userProperties: {},
    screenResolution: new Vec2(1920, 1080),
    canvasSize: new Vec2(1920, 1080),
    AUDIO_RESOLUTION_16: 16,
    AUDIO_RESOLUTION_32: 32,
    AUDIO_RESOLUTION_64: 64,
    isDesktopDevice: () => true,
    isMobileDevice: () => false,
    isWallpaper: () => true,
    isScreensaver: () => false,
    isRunningInEditor: () => false,
    isPortrait: () => engine.screenResolution.y > engine.screenResolution.x,
    isLandscape: () => engine.screenResolution.y <= engine.screenResolution.x,
    openUserShortcut: () => false,
    registerAudioBuffers(resolution) {
        __uses('audio response');
        const n = [16, 32, 64].includes(resolution) ? resolution : 64;
        const buffers = { left: new Float32Array(n), right: new Float32Array(n), average: new Float32Array(n) };
        __audioBuffers.push(buffers);
        return buffers;
    },
    // For createLayer.
    registerAsset(file) { return new __Asset(file); },
    setTimeout(callback, delay) {
        const t = { callback, at: engine.runtime + (delay || 0) / 1000, every: 0, live: true, self: __self() };
        __timers.push(t);
        return () => { t.live = false; };
    },
    setInterval(callback, delay) {
        const every = Math.max(delay || 0, 1) / 1000;
        const t = { callback, at: engine.runtime + every, every, live: true, self: __self() };
        __timers.push(t);
        return () => { t.live = false; };
    },
};

function __runTimers() {
    for (const t of __timers.slice()) {
        if (!t.live || engine.runtime < t.at) continue;
        if (t.every > 0) t.at += Math.max(t.every, engine.runtime - t.at);
        else t.live = false;
        __enter(t.self);
        try { t.callback(); } catch (e) { __problem(`timer: ${e}${e && e.stack ? '\n' + e.stack : ''}`); }
    }
    for (let i = __timers.length - 1; i >= 0; i--) if (!__timers[i].live) __timers.splice(i, 1);
}

// Stand-ins for what isn't supported: they record the use (which the
// support check reports) and do nothing.
function __unsupported(what) {
    __uses(what);
    const stub = {
        play() {}, pause() {}, stop() {}, isPlaying: () => false, getFrame: () => 0, setFrame() {},
        join() {}, addEndedCallback() {}, frameCount: 1, duration: 0, rate: 1, fps: 30, name: '',
    };
    return stub;
}

// Shader settings arrive as arrays of numbers: one is a number, more a vector.
function __fromNumbers(n) {
    switch (n.length) {
        case 0: return 0;
        case 1: return n[0];
        case 2: return new Vec2(n[0], n[1]);
        case 3: return new Vec3(n[0], n[1], n[2]);
        default: return new Vec4(n[0], n[1], n[2], n[3]);
    }
}

class Material {
    constructor(constants) {
        for (const k in constants) this[k] = __fromNumbers(constants[k]);
    }
    getAnimation() { return __unsupported('SceneScript: animations'); }
}

class Effect {
    constructor(desc) {
        this.name = desc.name;
        this.visible = desc.visible;
        this.__materials = desc.passes.map((p) => new Material(p));
    }
    getMaterial(i) { return this.__materials[i || 0]; }
    getMaterialCount() { return this.__materials.length; }
    setMaterialProperty(name, value) {
        for (const m of this.__materials) if (name in m) m[name] = value;
    }
    executeMaterialFunction() { __uses('SceneScript: material functions'); }
    getAnimation() { return __unsupported('SceneScript: animations'); }
}

// A sprite sheet's playback (`getTextureAnimation`). The layer plays on
// scene time until a script asks for this; from then on the clock is
// here, and the renderer draws the frame it says (`sheetTime`).
class TextureAnimation {
    constructor(frames) {
        this.__frames = frames;
        this.__total = frames.reduce((a, b) => a + Math.max(b, 0), 0);
        this.__time = this.__wrap(engine.runtime);
        this.__playing = true;
        this.rate = 1;
    }
    get frameCount() { return this.__frames.length; }
    get duration() { return this.__total; }
    play() { this.__playing = true; }
    pause() { this.__playing = false; }
    stop() { this.__playing = false; this.__time = 0; }
    isPlaying() { return this.__playing; }
    getFrame() {
        let t = this.__time;
        for (let i = 0; i < this.__frames.length; i++) {
            if (t < this.__frames[i]) return i;
            t -= this.__frames[i];
        }
        return Math.max(0, this.__frames.length - 1);
    }
    setFrame(n) {
        const last = this.__frames.length - 1;
        const to = Math.max(0, Math.min(last, Math.floor(Number(n) || 0)));
        this.__time = this.__frames.slice(0, to).reduce((a, b) => a + b, 0);
    }
    __wrap(t) { return this.__total > 0 ? ((t % this.__total) + this.__total) % this.__total : 0; }
    __advance(dt) { if (this.__playing) this.__time = this.__wrap(this.__time + dt * (Number(this.rate) || 0)); }
}
const __textureAnimations = [];

// A puppet's animation layer (`getAnimationLayer`): scripts can weigh it,
// speed it, show it, pause it and rewind it.
class AnimationLayer {
    constructor(desc) {
        this.name = desc.name;
        this.blend = desc.blend;
        this.rate = desc.rate;
        this.visible = desc.visible;
        this.__playing = true;
        this.__rewinds = 0;
    }
    play() { this.__playing = true; }
    pause() { this.__playing = false; }
    stop() { this.__playing = false; this.__rewinds++; }
    isPlaying() { return this.__playing; }
    getFrame() { __uses('SceneScript: animation frames'); return 0; }
    setFrame() { __uses('SceneScript: animation frames'); }
    get frameCount() { __uses('SceneScript: animation frames'); return 1; }
}

class Layer {
    constructor(desc) {
        this.id = desc.id;
        this.name = desc.name;
        this.__kind = desc.kind;
        this.origin = new Vec3(desc.origin[0], desc.origin[1], desc.origin[2]);
        this.scale = new Vec3(desc.scale[0], desc.scale[1], desc.scale[2]);
        this.angles = new Vec3(desc.angles[0], desc.angles[1], desc.angles[2]);
        this.visible = desc.visible;
        this.alpha = desc.alpha;
        this.color = new Vec3(desc.color[0], desc.color[1], desc.color[2]);
        this.parallaxDepth = new Vec2(desc.parallax[0], desc.parallax[1]);
        this.__size = new Vec2(desc.size[0], desc.size[1]);
        this.text = desc.text;
        this.solid = false;
        this.perspective = false;
        this.alignment = 'center';
        this.__effects = desc.effects.map((e) => new Effect(e));
        this.__parent = desc.parent;
        this.__startsSilent = !!desc.startsSilent;
        // A sprite sheet's frame times, in seconds.
        this.__sheet = desc.sheet || [];
        this.__animationLayers = (desc.animationLayers || []).map((a) => new AnimationLayer(a));
    }
    get size() { return this.__size.copy(); }
    // Vectors are values, as in Wallpaper Engine: a layer keeps a copy of
    // what it's given and hands out copies, so a script that sets one
    // vector on many layers and changes it between them gets each value.
    get origin() { return __copied(this.__origin); }
    set origin(v) { this.__origin = __copied(v); }
    get scale() { return __copied(this.__scale); }
    set scale(v) { this.__scale = __copied(v); }
    get angles() { return __copied(this.__angles); }
    set angles(v) { this.__angles = __copied(v); }
    get color() { return __copied(this.__color); }
    set color(v) { this.__color = __copied(v); }
    get parallaxDepth() { return __copied(this.__parallaxDepth); }
    set parallaxDepth(v) { this.__parallaxDepth = __copied(v); }
    getEffect(which) {
        return typeof which === 'number' ? this.__effects[which] : this.__effects.find((e) => e.name === which);
    }
    getEffectCount() { return this.__effects.length; }
    getParent() { return this.__parent === null ? undefined : __layers.find((l) => l.id === this.__parent); }
    getChildren() { return __layers.filter((l) => l.__parent === this.id); }
    setParent() { __uses('SceneScript: changing parents'); }
    getAnimation() { return __unsupported('SceneScript: animations'); }
    getTextureAnimation() {
        if (!this.__textureAnimation) {
            this.__textureAnimation = new TextureAnimation(this.__sheet);
            __textureAnimations.push(this.__textureAnimation);
        }
        return this.__textureAnimation;
    }
    getVideoTexture() { return __unsupported('SceneScript: video textures'); }
    // Played once over the layers: reported when a script gets that far.
    playSingleAnimation() { return __unsupported('SceneScript: animations'); }
    getAnimationLayer(which) {
        return typeof which === 'number' ? this.__animationLayers[which] : this.__animationLayers.find((a) => a.name === which);
    }
    createAnimationLayer() { return __unsupported('SceneScript: animations'); }
    destroyAnimationLayer() { __uses('SceneScript: animations'); return false; }
    getAnimationLayerCount() { return this.__animationLayers.length; }
    // Sound layers, which the plugin plays as the renderer says
    // (`Scripts::sound_states`): play() starts one from the beginning, or
    // resumes it if paused; stop() stops it; pause() pauses it.
    play() {
        if (this.__kind !== 'sound') return __uses('SceneScript: playback control');
        const s = this.__soundNow();
        __sounds[this.id] = { state: 'playing', starts: s.state === 'paused' ? s.starts : s.starts + 1 };
    }
    stop() {
        if (this.__kind !== 'sound') return __uses('SceneScript: playback control');
        __sounds[this.id] = { state: 'stopped', starts: this.__soundNow().starts };
    }
    pause() {
        if (this.__kind !== 'sound') return __uses('SceneScript: playback control');
        const s = this.__soundNow();
        if (s.state === 'playing') __sounds[this.id] = { state: 'paused', starts: s.starts };
    }
    isPlaying() { return this.__kind === 'sound' && this.__soundNow().state === 'playing'; }
    __soundNow() {
        return __sounds[this.id] || { state: this.visible && !this.__startsSilent ? 'playing' : 'stopped', starts: 0 };
    }
    emitParticles() { __uses('SceneScript: particle control'); }
    rotateObjectSpace() { __uses('SceneScript: object-space rotation'); }
    lookAt() { __uses('SceneScript: lookAt'); }
    lookAtYaw() { __uses('SceneScript: lookAt'); }
}

const __layers = [];
let __camera = { free: false };
// Layers (indices into __layers) in drawing order; whether scripts changed
// it, and layers they destroyed, since the renderer last asked (__changes).
let __order = [];
let __orderChanged = false;
const __destroyed = [];
function __changes() {
    const out = JSON.stringify({ destroyed: __destroyed.splice(0), order: __orderChanged ? __order : null });
    __orderChanged = false;
    return out;
}
let __zoom = 1;

function __copied(v) { return v && typeof v === 'object' && typeof v.copy === 'function' ? v.copy() : v; }

class __Asset {
    constructor(file) { this.file = String(file); }
}
// The settings for a layer of one asset: an image's model or a particle
// system. Other assets can't be layers yet.
function __configFor(file) {
    if (typeof file !== 'string') return null;
    const name = file.replace(/^.*\//, '').replace(/\.json$/, '');
    if (/^particles\/.*\.json$/.test(file)) return { name, particle: file };
    if (/^models\/.*\.json$/.test(file)) return { name, image: file };
    return null;
}
globalThis.thisScene = {
    // By index in drawing order, or by name.
    getLayer(which) {
        if (typeof which === 'number') return __layers[__order[which]];
        return __layers.find((l) => l.name === which && !l.__destroyed);
    },
    getLayerByID: (id) => __layers.find((l) => String(l.id) === String(id) && !l.__destroyed),
    getLayerCount: () => __order.length,
    getLayerIndex: (l) => __order.indexOf(__layers.indexOf(typeof l === 'string' ? thisScene.getLayer(l) : l)),
    enumerateLayers: () => __order.map((i) => __layers[i]),
    getInitialLayerConfig: (l) => {
        const layer = typeof l === 'object' ? l : thisScene.getLayer(l);
        return layer ? JSON.parse(__initialConfigs[__layers.indexOf(layer)]) : undefined;
    },
    // From a layer's settings (`getInitialLayerConfig`), an asset
    // (`engine.registerAsset`) or an asset's path. The renderer builds it
    // before the next frame; its own scripts start at once.
    createLayer(what) {
        const config = typeof what === 'string' ? __configFor(what)
            : what instanceof __Asset ? __configFor(what.file)
            : what && typeof what === 'object' ? what : null;
        if (!config) {
            __uses('SceneScript: creating layers');
            return undefined;
        }
        const self = __self(), overrides = __overrides;
        const desc = __describe(JSON.stringify(config), self.workshop);
        if (!desc) return undefined;
        const d = JSON.parse(desc);
        const layer = new Layer(d);
        __layers.push(layer);
        __initialConfigs.push(d.config);
        __order.push(__layers.length - 1);
        __orderChanged = true;
        const before = __scripts.length;
        __loadCreated();
        for (const e of __scripts.slice(before)) {
            const r = __call(e, 'init', __get(e.target));
            if (r !== undefined) __set(e.target, r);
            __call(e, 'applyUserProperties', Object.assign({}, engine.userProperties));
        }
        __enter(self);
        __overrides = overrides;
        return layer;
    },
    destroyLayer(l) {
        const layer = typeof l === 'object' ? l : thisScene.getLayer(l);
        const index = __layers.indexOf(layer);
        if (index < 0 || layer.__destroyed) return false;
        layer.__destroyed = true;
        layer.visible = false;
        for (const e of __scripts) if (e.self.layer === layer) e.failed = true;
        __order.splice(__order.indexOf(index), 1);
        __destroyed.push(index);
        return true;
    },
    // Moves a layer to `index` in drawing order.
    sortLayer(l, index) {
        const layer = typeof l === 'object' ? l : thisScene.getLayer(l);
        const at = __order.indexOf(__layers.indexOf(layer));
        if (at < 0 || !__isNum(index)) return false;
        __order.splice(at, 1);
        __order.splice(Math.max(0, Math.min(__order.length, Math.floor(index))), 0, __layers.indexOf(layer));
        __orderChanged = true;
        return true;
    },
    getAnimation() { return __unsupported('SceneScript: animations'); },
    // A 3D scene's camera (without camera paths) is the scripts' to move,
    // at any time: its eye, centre and up go to the renderer through
    // __general (cameraeye, cameracenter, cameraup).
    //
    // A 2D scene's: as the scene starts, a script may set the zoom (which
    // goes to the scene's zoom setting). Anything else, or later, isn't
    // followed. Its eye and centre are stand-ins: a script that moves them
    // is caught when it sets them.
    getCameraTransforms() {
        const z = 'zoom' in __general ? __general.zoom : __zoom;
        if (__camera.free) return { eye: __camera.eye.copy(), center: __camera.center.copy(), up: __camera.up.copy(), zoom: z };
        if (!__starting) __uses('SceneScript: camera');
        return { eye: new Vec3(0, 0, 1), center: new Vec3(0), up: new Vec3(0, 1, 0), zoom: z };
    },
    setCameraTransforms(t) {
        if (__camera.free && t && [t.eye, t.center, t.up].every((v) => v instanceof Vec3)) {
            const z = 'zoom' in __general ? __general.zoom : __zoom;
            if (__isNum(t.zoom) && t.zoom !== z) __uses('SceneScript: camera');
            for (const k of ['eye', 'center', 'up']) {
                __camera[k] = t[k].copy();
                __general['camera' + k] = __camera[k];
            }
            return;
        }
        const same = (v, x, y, z) => v instanceof Vec3 && v.x === x && v.y === y && v.z === z;
        if (__camera.free || !__starting || !t || !same(t.eye, 0, 0, 1) || !same(t.center, 0, 0, 0) || !same(t.up, 0, 1, 0) || !__isNum(t.zoom)) {
            __uses('SceneScript: camera');
            return;
        }
        __general.zoom = t.zoom;
    },
};
let __initialConfigs = [];

// The script-properties builder. finish() gives an object of values: the
// script's defaults, then what the scene set (__overrides, from Rust).
let __overrides = {};
function createScriptProperties() {
    const values = {};
    const builder = {};
    const add = (kind) => (o) => {
        let v = o.value;
        if (v === undefined && kind === 'combo' && o.options && o.options.length) v = o.options[0].value;
        if (kind === 'color' && typeof v === 'string') v = new Vec3(v);
        values[o.name] = v;
        return builder;
    };
    for (const kind of ['checkbox', 'slider', 'text', 'combo', 'color', 'file', 'directory', 'textinput']) {
        builder['add' + kind[0].toUpperCase() + kind.slice(1)] = add(kind);
    }
    builder.finish = () => {
        for (const k in __overrides) {
            const v = __overrides[k];
            values[k] = typeof values[k] === 'object' && values[k] instanceof Vec3 && typeof v === 'string' ? new Vec3(v) : v;
        }
        return values;
    };
    return builder;
}
globalThis.createScriptProperties = createScriptProperties;

// What Rust gives: the layers, the user properties, the screen.
function __setup(json) {
    const s = JSON.parse(json);
    for (const d of s.layers) __layers.push(new Layer(d));
    __order = __layers.map((_, i) => i);
    __initialConfigs = s.configs;
    // Colours arrive as "r g b" strings; scripts get them as Vec3.
    for (const k in s.userProperties) {
        const v = s.userProperties[k];
        if (typeof v === 'string' && /^\s*-?[\d.]+(\s+-?[\d.]+){2}\s*$/.test(v)) s.userProperties[k] = new Vec3(v);
    }
    engine.userProperties = s.userProperties;
    engine.canvasSize = new Vec2(s.canvas[0], s.canvas[1]);
    __zoom = s.zoom;
    const c = s.camera;
    __camera = { free: c.free, eye: new Vec3(c.eye[0], c.eye[1], c.eye[2]), center: new Vec3(c.center[0], c.center[1], c.center[2]), up: new Vec3(c.up[0], c.up[1], c.up[2]) };
    engine.screenResolution = new Vec2(s.screen[0], s.screen[1]);
}

// Property scripts, in scene order.
const __scripts = [];

// A property's value as a script sees it, and back.
function __get(target) {
    const o = target.object;
    switch (target.kind) {
        case 'layer': {
            const v = o[target.property];
            return v instanceof Vec3 || v instanceof Vec2 ? v.copy() : v;
        }
        case 'effect': return o.visible;
        case 'constant':
        case 'override':
        case 'general': {
            const v = o[target.property];
            return typeof v === 'object' && v !== null && v.copy ? v.copy() : v;
        }
    }
}

// Scene settings scripts drive (Rust's `SCRIPTABLE_GENERAL`), by key.
const __general = {};

// A scene file's value as scripts see it: "1 0 0" is a Vec3.
function __fromScene(v) {
    if (typeof v !== 'string') return v;
    const parts = v.trim().split(/\s+/).map(Number);
    if (parts.some((n) => Number.isNaN(n))) return v;
    if (parts.length === 3) return new Vec3(parts[0], parts[1], parts[2]);
    if (parts.length === 2) return new Vec2(parts[0], parts[1]);
    return parts[0];
}

function __generalState() {
    const out = {};
    for (const k in __general) {
        const v = __general[k];
        out[k] = __isNum(v) ? [v] : typeof v === 'boolean' ? [v ? 1 : 0] : __vec(v, v && v.z !== undefined ? 3 : 2);
    }
    return JSON.stringify(out);
}
function __set(target, v) {
    const o = target.object;
    const current = o[target.kind === 'effect' ? 'visible' : target.property];
    // A number for a vector property fills every component.
    if (__isNum(v) && current instanceof Vec3) v = new Vec3(v);
    else if (__isNum(v) && current instanceof Vec2) v = new Vec2(v);
    else if (current instanceof Vec3 && v && typeof v === 'object' && !(v instanceof Vec3)) v = new Vec3(v);
    if (target.kind === 'effect') o.visible = !!v;
    else o[target.property] = v;
}

// Where a script is attached, from Rust's description.
function __target(json) {
    const d = JSON.parse(json);
    const layer = __layers[d.layer];
    switch (d.kind) {
        case 'layer': return { kind: 'layer', layer, object: layer, property: d.property };
        case 'effect': return { kind: 'effect', layer, object: layer.__effects[d.effect] };
        case 'constant': return { kind: 'constant', layer, object: layer.__effects[d.effect].__materials[d.pass], property: d.property };
        case 'general':
            if (!(d.property in __general)) __general[d.property] = __fromScene(d.value);
            return { kind: 'general', layer: undefined, object: __general, property: d.property };
        case 'override': {
            // Particle instance overrides: only those scripts drive.
            const o = layer.__overrides || (layer.__overrides = {});
            if (!(d.property in o)) o[d.property] = __fromScene(d.value);
            return { kind: 'override', layer, object: o, property: d.property };
        }
    }
    throw new Error(`unknown target ${json}`);
}

// What `thisLayer` and `thisObject` are while a script runs, and the
// workshop item its asset paths are relative to (`__workshopId`).
let __workshop = '';
function __self() { return { layer: globalThis.thisLayer, object: globalThis.thisObject, workshop: __workshop }; }
function __enter(self) {
    globalThis.thisLayer = self.layer;
    globalThis.thisObject = self.object;
    __workshop = self.workshop || '';
}

// Before Rust evaluates a script: its layer, and the scene's settings for
// its properties (`scriptproperties`).
function __prepare(targetJson, overridesJson) {
    const t = __target(targetJson);
    __enter({ layer: t.layer, object: t.object });
    __overrides = JSON.parse(overridesJson);
}

// Registers a script that Rust has evaluated as a module (its namespace).
function __addScript(ns, targetJson, label) {
    const target = __target(targetJson);
    const workshop = typeof ns.__workshopId === 'string' ? ns.__workshopId : '';
    __scripts.push({ ns, target, label, failed: false, self: { layer: target.layer, object: target.object, workshop } });
}

function __call(entry, name, ...args) {
    if (entry.failed || typeof entry.ns[name] !== 'function') return undefined;
    __enter(entry.self);
    try {
        return entry.ns[name](...args);
    } catch (e) {
        entry.failed = true;
        __problem(`SceneScript error in ${entry.label} (${name}): ${e}${e && e.stack ? '\n' + e.stack : ''}`);
        return undefined;
    }
}

// While the scene starts; and sound layers scripts played, paused or
// stopped ({state, starts}), by layer id.
let __starting = false;
const __sounds = {};
function __soundState() { return JSON.stringify(__sounds); }

function __start() {
    __starting = true;
    for (const e of __scripts) {
        const r = __call(e, 'init', __get(e.target));
        if (r !== undefined) __set(e.target, r);
    }
    // At load, every user property counts as changed.
    for (const e of __scripts) __call(e, 'applyUserProperties', Object.assign({}, engine.userProperties));
    __starting = false;
}

// What engine.registerAudioBuffers handed out, refilled each frame.
const __audioBuffers = [];

// Pointer events on layers. The topmost layer under the pointer that
// handles any gets them; one pressed keeps the pointer's moves and its
// release until then, so drags work.
const __CURSOR_EVENTS = ['cursorEnter', 'cursorLeave', 'cursorMove', 'cursorDown', 'cursorUp', 'cursorClick'];
let __hover = null, __captured = null, __pressed = null, __lastDown = false, __lastWorld = null;
function __handles(layer) {
    return __scripts.some((e) => e.self.layer === layer && !e.failed && __CURSOR_EVENTS.some((n) => typeof e.ns[n] === 'function'));
}
function __send(layer, name, cursor) {
    for (const e of __scripts) {
        if (e.self.layer !== layer) continue;
        const event = { worldPosition: new Vec3(cursor.world[0], cursor.world[1], cursor.world[2]), screenPosition: new Vec2(cursor.screen[0], cursor.screen[1]) };
        __call(e, name, event);
    }
}
function __pointer(cursor) {
    const over = (cursor.over || []).map((i) => __layers[i]).find((l) => l && __handles(l)) || null;
    if (over !== __hover) {
        if (__hover) __send(__hover, 'cursorLeave', cursor);
        if (over) __send(over, 'cursorEnter', cursor);
        __hover = over;
    }
    const moved = __lastWorld && (__lastWorld[0] !== cursor.world[0] || __lastWorld[1] !== cursor.world[1]);
    const target = __captured || over;
    if (moved && target) __send(target, 'cursorMove', cursor);
    if (cursor.down && !__lastDown) {
        __captured = __pressed = over;
        if (over) __send(over, 'cursorDown', cursor);
    } else if (!cursor.down && __lastDown) {
        const up = __captured || over;
        if (up) __send(up, 'cursorUp', cursor);
        if (__pressed && __pressed === over) __send(over, 'cursorClick', cursor);
        __captured = __pressed = null;
    }
    __lastDown = cursor.down;
    __lastWorld = cursor.world;
}

function __frame(runtime, frametime, timeOfDay, cursorJson) {
    const cursor = JSON.parse(cursorJson);
    for (const b of __audioBuffers) {
        // 64 bands per channel come in; coarser buffers take the loudest of
        // theirs (as `audio::Spectrum::channel` does).
        const n = b.left.length, per = 64 / n;
        for (let i = 0; i < n; i++) {
            let l = 0, r = 0;
            for (let j = 0; j < per; j++) {
                l = Math.max(l, cursor.audio[0][i * per + j]);
                r = Math.max(r, cursor.audio[1][i * per + j]);
            }
            b.left[i] = l;
            b.right[i] = r;
            b.average[i] = (b.left[i] + b.right[i]) / 2;
        }
    }
    input.cursorWorldPosition = new Vec3(cursor.world[0], cursor.world[1], cursor.world[2]);
    input.cursorScreenPosition = new Vec2(cursor.screen[0], cursor.screen[1]);
    input.cursorLeftDown = cursor.down;
    engine.runtime = runtime;
    engine.frametime = frametime;
    engine.timeOfDay = timeOfDay;
    __pointer(cursor);
    for (const a of __textureAnimations) a.__advance(frametime);
    __runTimers();
    for (const e of __scripts) {
        if (typeof e.ns.update !== 'function') continue;
        const r = __call(e, 'update', __get(e.target));
        if (r !== undefined) __set(e.target, r);
    }
}

const __vec = (v, n) => (v && typeof v === 'object' ? [v.x, v.y, v.z, v.w].slice(0, n) : __isNum(v) ? Array(n).fill(v) : null);

// An object's settings as numbers, by key.
function __numbers(m) {
    const out = {};
    for (const k in m) {
        const v = m[k];
        out[k] = __isNum(v) ? [v] : typeof v === 'boolean' ? [v ? 1 : 0] : __vec(v, v && v.w !== undefined ? 4 : v && v.z !== undefined ? 3 : 2);
    }
    return out;
}

// What Rust reads back each frame.
function __state() {
    return JSON.stringify(__layers.map((l) => ({
        origin: __vec(l.origin, 3),
        scale: __vec(l.scale, 3),
        angles: __vec(l.angles, 3),
        visible: !!l.visible,
        alpha: Number(l.alpha),
        color: __vec(l.color, 3),
        text: l.text === undefined || l.text === null ? null : String(l.text),
        overrides: __numbers(l.__overrides || {}),
        sheetTime: l.__textureAnimation ? l.__textureAnimation.__time : null,
        animationLayers: l.__animationLayers.map((a) => ({
            blend: Number(a.blend), rate: Number(a.rate), visible: !!a.visible, playing: a.__playing, rewinds: a.__rewinds,
        })),
        effects: l.__effects.map((e) => ({
            visible: !!e.visible,
            passes: e.__materials.map(__numbers),
        })),
    })));
}

Object.assign(globalThis, { __setup, __prepare, __addScript, __start, __frame, __state, __generalState, __changes });
