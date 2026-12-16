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

function playback({ needs, stored = {}, fail = false }) {
    const asked = [];
    const localStorage = { ...stored };
    Object.defineProperty(localStorage, 'getItem', { value: (k) => localStorage[k] ?? null });
    const page = createPage({
        scripts: ['bitrateTest.js'],
        globals: {
            XMLHttpRequest: class { open() {} send() {} }, PerformanceObserver: class { observe() {} }, localStorage,
            fetch: async (url) => {
                const limit = Number(/MaxStreamingBitrate=(\d+)/.exec(url)?.[1]);
                asked.push(limit);
                if (fail && asked.length === 1) throw new Error('offline');
                const body = { MediaSources: [limit >= needs ? {} : { TranscodingUrl: '/t' }] };
                return { ok: true, json: async () => body, clone() { return this; } };
            }
        }
    });
    const ask = async (more = '') => (await (await page.window.fetch(
        'https://s/Items/1/PlaybackInfo?MaxStreamingBitrate=28000000' + more, { method: 'POST' })).json()).MediaSources[0];
    return { asked, ask };
}

test('an original that fits 85% of the connection is not converted', async () => {
    const { asked, ask } = playback({ needs: 33e6 });
    assert.deepEqual(await ask(), {});
    assert.deepEqual(asked, [34e6]);
});

test('a conversion is only ever asked for with the usual limit', async () => {
    const { asked, ask } = playback({ needs: 60e6 });
    assert.ok((await ask()).TranscodingUrl);
    assert.deepEqual(asked, [34e6, 28e6]);
});

test('a quality chosen by hand and a forced conversion are left alone', async () => {
    const manual = playback({ needs: 33e6, stored: { 'enableautobitratebitrate-Video-false': 'false' } });
    await manual.ask();
    assert.deepEqual(manual.asked, [28e6]);
    const forced = playback({ needs: 33e6 });
    await forced.ask('&EnableDirectPlay=false');
    assert.deepEqual(forced.asked, [28e6]);
});

test('when the first question fails the usual one is asked', async () => {
    const { asked, ask } = playback({ needs: 33e6, fail: true });
    await ask();
    assert.deepEqual(asked, [34e6, 28e6]);
});
