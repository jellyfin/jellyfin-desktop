'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage, flush } = require('./harness.js');

// A module loader with a file name function like the ones webpack generates.
function load({ names, failing = false, webpack = true }) {
    const loaded = [];
    const require = { e: (id) => { loaded.push(id); return failing ? Promise.reject(new Error('offline')) : Promise.resolve(); } };
    require.u = new Function('e', `return (${names}[e] || e) + '.' + ({11:"aa11",22:"bb22",33:"cc33"})[e] + '.chunk.js'`);
    const warnings = [];
    const page = createPage({
        scripts: ['playerPreload.js'],
        globals: {
            requestIdleCallback: (fn) => fn(),
            ...(webpack && { webpackChunk: { push: ([, , run]) => run(require) } })
        }
    });
    page.window.console.warn = (...args) => warnings.push(args.join(' '));
    page.windowTarget.fire('load');
    return { page, loaded, warnings };
}

const NAMES = '({11:"home",22:"playback-video-index-html",33:"playback-video"})';

test('loads only the playback screen, once the page has settled', async () => {
    const { page, loaded, warnings } = load({ names: NAMES });
    page.clock.advance(4999);
    assert.deepEqual(loaded, []);
    page.clock.advance(1);
    assert.deepEqual(loaded, ['22', '33']);
    await flush();
    assert.deepEqual(warnings, []);
});

test('other file names, other bundlers and failed downloads change nothing', async () => {
    const renamed = load({ names: '({11:"home",22:"video-osd"})' });
    renamed.page.clock.advance(10000);
    assert.deepEqual(renamed.loaded, []);

    const other = load({ names: NAMES, webpack: false });
    other.page.clock.advance(10000);
    assert.deepEqual(other.loaded, []);

    const offline = load({ names: NAMES, failing: true });
    offline.page.clock.advance(10000);
    await flush();
    assert.equal(offline.warnings.length, 2);
});
