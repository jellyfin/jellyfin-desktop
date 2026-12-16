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
