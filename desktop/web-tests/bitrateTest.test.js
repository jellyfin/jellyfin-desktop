'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage } = require('./harness.js');

function setup() {
    const sent = [];
    let onEntries;
    class XMLHttpRequest {
        open(method, url) { this.url = url; this.readyState = 1; }
        send() { sent.push(this.url); }
        abort() { this.readyState = 0; }
    }
    const page = createPage({
        scripts: ['bitrateTest.js'],
        globals: {
            XMLHttpRequest,
            PerformanceObserver: class { constructor(cb) { onEntries = cb; } observe() {} }
        }
    });
    const request = (url) => {
        const xhr = new page.window.XMLHttpRequest();
        xhr.open('GET', url);
        xhr.send(null);
        return xhr;
    };
    return { ...page, sent, request, activity: () => onEntries() };
}
const TEST = 'https://s/Playback/BitrateTest?Size=500000';

test('the speed test waits until the page has been quiet', () => {
    const page = setup();
    page.request(TEST);
    for (let i = 0; i < 10; i++) { page.clock.advance(300); page.activity(); }
    assert.deepEqual(page.sent, []);
    page.clock.advance(700);
    assert.deepEqual(page.sent, [TEST]);
    page.clock.advance(20000);
    assert.equal(page.sent.length, 1);
    assert.equal(page.clock.active, 0);
});

test('a page that never goes quiet still gets its speed test', () => {
    const page = setup();
    page.request(TEST);
    for (let i = 0; i < 90; i++) { page.clock.advance(100); page.activity(); }
    assert.deepEqual(page.sent, [TEST]);
});

test('pressing play sends it at once, other clicks do not', () => {
    const page = setup();
    page.request(TEST);
    page.documentTarget.fire('pointerdown', { type: 'pointerdown', target: { closest: () => null } });
    assert.deepEqual(page.sent, []);
    page.documentTarget.fire('pointerdown', { type: 'pointerdown', target: { closest: () => ({}) } });
    assert.deepEqual(page.sent, [TEST]);
    page.clock.advance(20000);
    assert.equal(page.sent.length, 1);
});

test('other requests and the larger tests are sent at once', () => {
    const page = setup();
    const urls = ['https://s/Items', 'https://s/Playback/BitrateTest?Size=1000000'];
    urls.forEach(page.request);
    assert.deepEqual(page.sent, urls);
});

test('a test cancelled while waiting is never sent', () => {
    const page = setup();
    page.request(TEST).abort();
    page.clock.advance(20000);
    assert.deepEqual(page.sent, []);
});

function quality({ stored = {}, held = false } = {}) {
    const store = { ...stored };
    const opened = [], sent = [];
    const page = createPage({
        scripts: ['bitrateTest.js'],
        globals: {
            PerformanceObserver: class { observe() {} },
            XMLHttpRequest: class { open(m, url) { opened.push(url); } send(body) { sent.push(body); } },
            localStorage: Object.assign(Object.create({ getItem: (k) => store[k] ?? null }), store),
            sessionStorage: { getItem: () => (held ? String(Date.now() + 60000) : null), setItem() {} },
            fetch: async (url, init) => ({ url, body: init?.body })
        }
    });
    const xhr = (url, body) => {
        const x = new page.window.XMLHttpRequest();
        x.open('POST', url);
        x.send(body);
    };
    return { page, opened, sent, xhr };
}
const INFO = 'https://s/Items/1/PlaybackInfo?userId=u&maxStreamingBitrate=10000000&startTimeTicks=0';
const BODY = '{"DeviceProfile":{},"MaxStreamingBitrate":10000000}';

test('with Auto quality the original file is asked for, by XHR and fetch', async () => {
    const q = quality();
    q.xhr(INFO, BODY);
    assert.match(q.opened[0], /maxStreamingBitrate=200000000&/);
    assert.match(q.sent[0], /"MaxStreamingBitrate":200000000/);
    const r = await q.page.window.fetch(INFO, { method: 'POST', body: BODY });
    assert.match(r.url, /maxStreamingBitrate=200000000/);
    assert.match(r.body, /"MaxStreamingBitrate":200000000/);
});

test('a quality chosen by hand, a step down and forced conversions are left alone', () => {
    const cases = [
        [quality({ stored: { 'enableautobitratebitrate-Video-false': 'false' } }), INFO],
        [quality({ held: true }), INFO],
        [quality(), INFO + '&enableDirectPlay=false&enableDirectStream=false']
    ];
    for (const [q, url] of cases) {
        q.xhr(url, BODY);
        assert.equal(q.opened[0], url);
        assert.equal(q.sent[0], BODY);
    }
});

test('other requests are not changed', () => {
    const q = quality();
    q.xhr('https://s/Items?maxStreamingBitrate=1', 'x');
    assert.deepEqual([q.opened, q.sent], [['https://s/Items?maxStreamingBitrate=1'], ['x']]);
});
