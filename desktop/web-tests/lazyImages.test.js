// Simulates scrolling a poster grid over a slow link with the real
// lazyImages.js, and measures how much of the visible area has no image yet.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage, hasBaseline } = require('./harness.js');

const VIEW = 1080, ROW = 360, COLUMNS = 8, ROWS = 120;
const RTT = 80, SERVER = 30, BYTES = 30000, BYTES_PER_MS = 2500; // 20 Mbit/s

// connections: 6 for HTTP/1.1, 100 streams for HTTP/2.
function simulate({ baseline, connections, scrollTop, duration, react = false, failEvery = 0, dropout }) {
    let now = 0, scroll = 0;
    const observers = [];
    class FakeObserver {
        constructor(callback, options) {
            this.callback = callback;
            const margins = String(options.rootMargin).split(' ');
            const px = (m) => (m.endsWith('%') ? parseFloat(m) / 100 * VIEW : parseFloat(m));
            this.top = px(margins[0]);
            this.bottom = px(margins[2] ?? margins[0]);
            this.targets = new Map();
            observers.push(this);
        }
        observe(t) { this.targets.set(t, undefined); }
        unobserve(t) { this.targets.delete(t); }
        disconnect() { this.targets.clear(); }
        check() {
            const entries = [];
            for (const [target, was] of this.targets) {
                const y = target.row * ROW - scroll;
                const isIntersecting = target.isConnected && y + ROW > -this.top && y < VIEW + this.bottom;
                if (isIntersecting !== was) {
                    this.targets.set(target, isIntersecting);
                    entries.push({ target, isIntersecting });
                }
            }
            if (entries.length) this.callback(entries, this);
        }
    }
    const page = createPage({
        baseline, scripts: ['lazyImages.js'],
        globals: {
            IntersectionObserver: FakeObserver,
            MutationObserver: class {
                constructor(cb) { this.cb = cb; }
                observe(t) { t.onFill = () => this.cb([{ target: t }]); }
            }
        }
    });

    const waiting = [], active = [];
    let requests = 0;
    const tiles = Array.from({ length: ROWS * COLUMNS }, (_, i) => ({
        row: Math.floor(i / COLUMNS), isConnected: true, filled: false, parentNode: {},
        hasAttribute() { return !this.filled; }
    }));
    const request = (tile) => {
        requests++;
        waiting.push({ tile, at: 0, left: BYTES, fails: failEvery > 0 && requests % failEvery === 0 });
    };
    const loader = new page.window.IntersectionObserver((entries) => {
        for (const e of entries) if (e.isIntersecting && !e.target.filled && !(react && e.target.mounted)) {
            e.target.mounted = true;
            request(e.target);
            if (react) loader.unobserve(e.target);
        }
    }, react ? { rootMargin: '100px' } : { rootMargin: '50%', threshold: 0 });
    tiles.forEach((t) => loader.observe(t));

    const STEP = 10;
    let empty = 0, seen = 0, settledAt = null;
    for (; now < duration; now += STEP) {
        scroll = Math.min(scrollTop(now), ROWS * ROW - VIEW);
        observers.forEach((o) => o.check());
        while (waiting.length && active.length < connections) {
            active.push(Object.assign(waiting.shift(), { at: now + RTT + SERVER }));
        }
        const down = dropout && now >= dropout[0] && now < dropout[1];
        const receiving = down ? [] : active.filter((r) => r.at <= now);
        for (const r of receiving) {
            r.left -= BYTES_PER_MS * STEP / receiving.length;
            if (r.left > 0) continue;
            active.splice(active.indexOf(r), 1);
            if (!r.fails) r.tile.filled = true;
            if (react) {
                page.documentTarget.fire(r.fails ? 'error' : 'load', { target: { tagName: 'IMG', parentNode: r.tile.parentNode } });
            } else if (!r.fails) {
                r.tile.onFill?.();
            }
        }
        page.clock.advance(STEP);
        const visible = tiles.filter((t) => (t.row + 1) * ROW > scroll && t.row * ROW < scroll + VIEW);
        const missing = visible.filter((t) => !t.filled).length;
        empty += missing;
        seen += visible.length;
        if (missing) settledAt = null; else settledAt ??= now;
    }
    return {
        emptyPercent: Math.round(empty / seen * 100), settledAt, requests,
        filled: tiles.filter((t) => t.filled).length
    };
}

const scrollFor = (ms, speed) => (t) => Math.min(t, ms) * speed;
const scenarios = {
    'first page': { scrollTop: () => 0, stopsAt: 0, duration: 6000 },
    'steady scroll, 1.5 screens/s': { scrollTop: scrollFor(6000, 1.6), stopsAt: 6000, duration: 8000 },
    'fast scroll, 4 screens/s': { scrollTop: scrollFor(5000, 4.3), stopsAt: 5000, duration: 9000 },
    'very fast scroll, 10 screens/s': { scrollTop: scrollFor(2500, 10.8), stopsAt: 2500, duration: 8000 },
    'jump far down': { scrollTop: (t) => (t < 300 ? 0 : 25000), stopsAt: 300, duration: 6000 },
    'fast scroll with a 1 s dropout': { scrollTop: scrollFor(5000, 4.3), stopsAt: 5000, duration: 10000, dropout: [2000, 3000] }
};

for (const [name, scenario] of Object.entries(scenarios)) {
    for (const [protocol, connections] of [['HTTP/1.1', 6], ['HTTP/2', 100]]) {
        for (const react of [false, true]) {
            test(`${name}, ${protocol}, ${react ? 'React' : 'in-house'} loader`, (t) => {
                const after = simulate({ ...scenario, connections, react });
                t.diagnostic('after  ' + JSON.stringify(after));
                assert.notEqual(after.settledAt, null, 'every visible tile ends up filled');
                if (!hasBaseline) return;
                const before = simulate({ ...scenario, connections, react, baseline: true });
                t.diagnostic('before ' + JSON.stringify(before));
                assert.ok(after.emptyPercent <= before.emptyPercent + 1, 'not more empty tiles than before');
                // While still scrolling a single late tile moves this, so only
                // compare once the scrolling has stopped.
                const limit = Math.max(before.settledAt ?? Infinity, scenario.stopsAt);
                assert.ok(after.settledAt <= limit + 100, 'settles no later than before');
            });
        }
    }
}

test('images that fail do not block the rest', () => {
    for (const react of [false, true]) {
        const r = simulate({ scrollTop: () => 0, duration: 30000, connections: 6, react, failEvery: 3 });
        assert.equal(r.requests, 12 * COLUMNS); // the view plus three screens ahead
        assert.equal(r.filled, 8 * COLUMNS);
    }
});

test('other observers are passed through untouched', () => {
    const made = [];
    class Native { constructor(callback, options) { made.push(options); this.native = true; } }
    const { window } = createPage({ scripts: ['lazyImages.js'], globals: { IntersectionObserver: Native } });
    const options = { rootMargin: '20px', threshold: 0.5 };
    const observer = new window.IntersectionObserver(() => {}, options);
    assert.ok(observer.native && made[0] === options && made.length === 1);
    assert.ok(new window.IntersectionObserver(() => {}, { rootMargin: '100px' }) instanceof window.IntersectionObserver);
});
