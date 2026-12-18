'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');

function page() {
    const live = new Set(); // listeners the "browser" holds
    let containers = 1;
    class EventTarget {}
    EventTarget.prototype.addEventListener = function (type, fn) { live.add(type + ':' + (fn.id ?? fn.name)); };
    EventTarget.prototype.removeEventListener = function (type, fn) { live.delete(type + ':' + (fn.id ?? fn.name)); };
    const window = Object.create(EventTarget.prototype);
    Object.assign(window, { EventTarget, document: { querySelectorAll: () => ({ length: containers }) } });
    window.window = window;
    vm.createContext(window);
    vm.runInContext(fs.readFileSync(path.join(__dirname, '..', 'web', 'bridge', 'pluginFixes.js'), 'utf8'), window);
    let n = 0;
    const handler = () => { const f = { hssScrollHandler() {} }.hssScrollHandler.bind(null); Object.defineProperty(f, 'name', { value: 'hssScrollHandler' }); f.id = 'hss' + n++; return f; };
    return { window, live, handler, setContainers: (c) => { containers = c; } };
}

test('only the newest plugin scroll listeners per home page are kept', () => {
    const p = page();
    for (let i = 0; i < 10; i++) p.window.addEventListener('scroll', p.handler());
    assert.deepEqual([...p.live], ['scroll:hss9']);
    p.setContainers(2);
    p.window.addEventListener('scroll', p.handler());
    assert.deepEqual([...p.live].sort(), ['scroll:hss10', 'scroll:hss9']);
});

test('other listeners, and listeners the plugin removes itself, are left alone', () => {
    const p = page();
    const other = function onScroll() {};
    p.window.addEventListener('scroll', other);
    p.window.addEventListener('resize', p.handler());
    const h = p.handler();
    p.window.addEventListener('scroll', h);
    p.window.removeEventListener('scroll', h);
    p.window.addEventListener('scroll', p.handler());
    assert.deepEqual([...p.live].sort(), ['resize:hss0', 'scroll:hss2', 'scroll:onScroll']);
});

test('a listener the plugin adds again is not removed', () => {
    const p = page();
    const h = p.handler();
    for (let i = 0; i < 5; i++) p.window.addEventListener('scroll', h);
    assert.deepEqual([...p.live], ['scroll:' + h.id]);
});
