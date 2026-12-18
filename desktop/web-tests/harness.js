// Loads the real bridge scripts into a vm context with small fakes for Tauri,
// the DOM, time and jellyfin-web. `baseline: true` loads the version from
// before the bridge clean-up instead, so tests can compare the two.
'use strict';
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const BASELINE = process.env.BRIDGE_BASELINE || 'f26ccd5';
const root = path.join(__dirname, '..', '..');

function source(name, baseline) {
    const file = 'desktop/web/bridge/' + name;
    return baseline
        ? execFileSync('git', ['show', `${BASELINE}:${file}`], { cwd: root, encoding: 'utf8', stdio: 'pipe' })
        : fs.readFileSync(path.join(root, file), 'utf8');
}

// A shallow clone may not have the baseline commit; those tests are skipped.
const hasBaseline = (() => {
    try { source('api.js', true); return true; } catch { return false; }
})();

class Clock {
    now = 0;
    #timers = new Map();
    #id = 0;
    setInterval = (fn, ms) => this.#add(fn, ms, ms);
    setTimeout = (fn, ms = 0) => this.#add(fn, ms, 0);
    clear = (id) => { this.#timers.delete(id); };
    get active() { return this.#timers.size; }
    #add(fn, ms, every) {
        this.#timers.set(++this.#id, { fn, at: this.now + ms, every });
        return this.#id;
    }
    advance(ms) {
        const end = this.now + ms;
        for (;;) {
            let next = null;
            for (const [id, t] of this.#timers) {
                if (t.at <= end && (!next || t.at < next[1].at)) next = [id, t];
            }
            if (!next) break;
            const [id, t] = next;
            this.now = t.at;
            if (t.every) t.at += t.every; else this.#timers.delete(id);
            t.fn();
        }
        this.now = end;
    }
}

class Element {
    constructor(tag) {
        this.tagName = tag;
        this.children = [];
        this.parentNode = null;
        this.style = {};
        this.listeners = {};
        const classes = new Set();
        this.classList = {
            add: (c) => { classes.add(c); this.onClassChange?.(); },
            remove: (c) => { classes.delete(c); this.onClassChange?.(); },
            contains: (c) => classes.has(c)
        };
    }
    get firstChild() { return this.children[0]; }
    get className() { return this._className || ''; }
    set className(v) { this._className = v; }
    set innerHTML(v) { this.children = []; }
    appendChild(c) { c.parentNode = this; this.children.push(c); return c; }
    insertBefore(c) { c.parentNode = this; this.children.unshift(c); return c; }
    removeChild(c) { this.children = this.children.filter((x) => x !== c); c.parentNode = null; }
    remove() { this.parentNode?.removeChild(this); }
    addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); }
    fire(name, e = {}) { (this.listeners[name] || []).forEach((fn) => fn({ target: this, preventDefault() {}, ...e })); }
    *walk() { yield this; for (const c of this.children) yield* c.walk?.() || []; }
}

// Same semantics as jellyfin-web's utils/events.ts; in particular off()
// without a function removes nothing.
const Events = {
    list: (obj, type) => ((obj._callbacks ||= {})[type] ||= []),
    on(obj, type, fn) { Events.list(obj, type).push(fn); },
    off(obj, type, fn) {
        const i = Events.list(obj, type).indexOf(fn);
        if (i !== -1) Events.list(obj, type).splice(i, 1);
    },
    trigger(obj, type, args = []) {
        Events.list(obj, type).slice(0).forEach((fn) => fn.apply(obj, [{ type }, ...args]));
    },
    count: (obj) => Object.values(obj._callbacks || {}).reduce((n, l) => n + l.length, 0)
};

const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function createPage({ baseline = false, scripts, failing = [], storage = {}, globals = {} }) {
    const clock = new Clock();
    const invokes = [];
    const listeners = {};
    const errors = [];
    const observers = [];
    const store = new Map(Object.entries(storage));
    const writes = [];
    const body = new Element('body');
    const head = new Element('head');
    const windowTarget = new Element('window');
    const documentTarget = new Element('document');
    const document = {
        body, head, readyState: 'complete', documentElement: new Element('html'),
        createElement: (t) => new Element(t),
        createTextNode: (text) => ({ text }),
        querySelector: (sel) => [...body.walk()].find((e) => e.classList?.contains(sel.slice(1))) || null,
        addEventListener: documentTarget.addEventListener.bind(documentTarget)
    };
    const settings = {
        main: { fullscreen: false, enableMPV: true, userWebClient: '' },
        video: { default_playback_speed: 1, aspect: 'normal' },
        audio: { channels: '2.0' }
    };
    const jmpInfo = {
        userAgent: 'test', settings, settingsUpdate: [],
        sections: [{ key: 'main', order: 0 }],
        settingsDescriptions: { main: [{ key: 'fullscreen' }] }
    };
    const window = {
        document, jmpInfo, Events,
        location: { origin: 'http://test' },
        addEventListener: windowTarget.addEventListener.bind(windowTarget),
        sessionStorage: {
            getItem: (k) => (store.has(k) ? store.get(k) : null),
            setItem: (k, v) => { writes.push(k); store.set(k, v); }
        },
        MutationObserver: class {
            constructor(cb) { this.cb = cb; }
            observe() { observers.push(this.cb); }
        },
        performance: { now: () => clock.now },
        setInterval: clock.setInterval, clearInterval: clock.clear,
        setTimeout: clock.setTimeout, clearTimeout: clock.clear,
        console: { log() {}, debug() {}, warn() {}, error: (...a) => errors.push(a.join(' ')) },
        __TAURI__: {
            core: {
                invoke(cmd, args) {
                    invokes.push({ cmd, args, at: clock.now });
                    return failing.includes(cmd) ? Promise.reject(new Error('no ' + cmd)) : Promise.resolve();
                }
            },
            event: { listen(name, fn) { (listeners[name] ||= []).push(fn); return Promise.resolve(() => {}); } }
        }
    };
    Object.assign(window, globals);
    window.window = window;
    vm.createContext(window);
    for (const name of scripts) vm.runInContext(source(name, baseline), window, { filename: name });

    return {
        window, clock, invokes, listeners, errors, writes, body, head, windowTarget, documentTarget, flush,
        emit: (name, ...payload) => (listeners[name] || []).forEach((fn) => fn({ payload })),
        // One MutationObserver delivery with one record per class change.
        mutateBody(fn) {
            let records = 0;
            body.onClassChange = () => records++;
            fn(body.classList);
            body.onClassChange = null;
            const list = Array.from({ length: records }, () => ({ attributeName: 'class' }));
            if (records) observers.forEach((cb) => cb(list));
        },
        count: (cmd) => invokes.filter((i) => i.cmd === cmd).length,
        total: () => invokes.length
    };
}

// The parts of jellyfin-web's playbackManager the bridge uses.
function createPlaybackManager() {
    return {
        _currentPlayer: null,
        currentTime() { return Math.floor(10000 * this._currentPlayer.currentTime()) / 10000; },
        duration() { return (this._currentPlayer.duration() || 0) * 10000; },
        getPlayerState: () => ({ NowPlayingItem: { MediaType: 'Video' } }),
        seekPercent(percent, player) { player.currentTime(percent / 100 * player.duration()); },
        getQueueShuffleMode: () => 'Sorted',
        getRepeatMode: () => 'RepeatNone',
        start(player) { this._currentPlayer = player; Events.trigger(this, 'playbackstart', [player, {}]); },
        // onPlayer: false is what happens when another item replaces this one.
        stop({ onPlayer = true } = {}) {
            if (onPlayer) Events.trigger(this._currentPlayer, 'playbackstop', [{}]);
            Events.trigger(this, 'playbackstop', [{}]);
        }
    };
}

function createVideoPlayer(page, extra = {}) {
    const calls = { show: 0 };
    const player = new page.window._mpvVideoPlayer({
        events: Events,
        loading: { show: () => calls.show++, hide() {} },
        appRouter: { showVideoOsd() {} },
        appHost: {}, globalize: {},
        appSettings: { get: () => 1, set() {} },
        dashboard: { default: { setBackdropTransparency() {} } },
        ...extra
    });
    return { player, calls };
}

const playOptions = { url: 'http://s/v', item: {}, mediaSource: { MediaStreams: [] } };

module.exports = { createPage, createPlaybackManager, createVideoPlayer, playOptions, Events, hasBaseline, flush };
