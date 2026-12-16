// Builds library pages with the real deferredCards.js, a small React with
// hooks and a page with a simple grid layout, and looks at what is on the page.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage } = require('./harness.js');

const WIDTH = 1600, HEIGHT = 900, CARD = { width: 200, height: 300 }, PER_ROW = 8;

class Node {
    constructor(tag) { Object.assign(this, { tag, children: [], parentNode: null, dataset: {}, style: {}, className: '' }); }
    get classList() {
        const list = () => this.className.split(' ').filter(Boolean);
        return {
            contains: (c) => list().includes(c),
            add: (c) => { if (!list().includes(c)) this.className = [...list(), c].join(' '); }
        };
    }
    get nextSibling() { return this.parentNode?.children[this.parentNode.children.indexOf(this) + 1]; }
    appendChild(c) { c.remove(); c.parentNode = this; this.children.push(c); return c; }
    remove() {
        if (this.parentNode) this.parentNode.children = this.parentNode.children.filter((c) => c !== this);
        this.parentNode = null;
    }
    *walk() { for (const c of this.children) { yield c; yield* c.walk(); } }
    querySelectorAll(selector) {
        const [, name, attribute] = /^\.([\w-]+)(\[data-id\])?$/.exec(selector);
        return [...this.walk()].filter((e) => e.classList.contains(name) && (!attribute || 'id' in e.dataset));
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0] || null; }
    getBoundingClientRect() { return this.measure(this); }
}

// Keyed children, state, refs and layout effects; updates are applied together.
function createReact(root) {
    let current, effects = [], tree = null, rendered = null, dirty = false;
    const hook = (make) => (current.hooks[current.index++] ??= make());
    const React = {
        useState(initial) {
            const h = hook(() => ({ value: initial() }));
            return [h.value, (value) => {
                if (!h.unmounted) h.value = value;
                dirty = true;
            }];
        },
        useRef: (value) => hook(() => ({ current: value })),
        useLayoutEffect(run, deps) {
            const h = hook(() => ({}));
            if (h.deps && deps.every((d, i) => d === h.deps[i])) return;
            h.deps = deps;
            effects.push({ h, run });
        },
        createElement: (type, props, ...children) => ({ type, props: { ...props, ...(children.length && { children }) } })
    };
    const runtime = { jsx: (type, props, key) => ({ type, props, key }), jsxs: (type, props, key) => ({ type, props, key }) };

    // Like React, takes only the outermost element off the page.
    function unmount(inst, detached) {
        for (const kid of inst.kids.values()) unmount(kid, detached || !!inst.dom);
        for (const h of inst.hooks) h.cleanup?.();
        if (inst.vnode.props.ref) inst.vnode.props.ref.current = null;
        if (!detached) inst.dom?.remove();
    }
    function update(inst, vnode, removed) {
        if (inst && inst.vnode.type !== vnode.type) { removed.push(inst); inst = null; }
        inst ??= { hooks: [], kids: new Map() };
        inst.vnode = vnode;
        const { type, props } = vnode;
        let kids = props.children;
        if (typeof type === 'function') {
            current = inst;
            inst.index = 0;
            kids = type(props);
        } else {
            inst.dom ??= new Node(type);
            if (props.className !== inst.className) inst.dom.className = inst.className = props.className || '';
            for (const [name, value] of Object.entries(props)) {
                if (!name.startsWith('data-') || inst.set?.[name] === value) continue;
                (inst.set ??= {})[name] = value;
                inst.dom.dataset[name.slice(5).replace(/-(.)/g, (_, c) => c.toUpperCase())] = value;
            }
            if (props.ref) props.ref.current = inst.dom;
        }
        const old = inst.kids;
        inst.kids = new Map();
        [kids ?? []].flat().forEach((kid, i) => {
            const key = kid.key ?? i;
            inst.kids.set(key, update(old.get(key), kid, removed));
            old.delete(key);
        });
        removed.push(...old.values());
        return inst;
    }
    const nodes = (inst) => (inst.dom ? [inst.dom] : [...inst.kids.values()].flatMap(nodes));
    function place(inst) {
        for (const kid of inst.kids.values()) place(kid);
        if (!inst.dom || !inst.kids.size) return;
        const wanted = [...inst.kids.values()].flatMap(nodes);
        const foreign = inst.dom.children.filter((c) => !wanted.includes(c) && !c.byReact);
        inst.dom.children = [...wanted, ...foreign];
        for (const c of wanted) { c.parentNode = inst.dom; c.byReact = true; }
    }
    function render(vnode) {
        if (vnode !== undefined) rendered = vnode;
        dirty = false;
        const removed = [];
        effects = [];
        if (rendered) tree = update(tree, rendered, removed);
        else { if (tree) removed.push(tree); tree = null; }
        for (const { h } of effects) { h.cleanup?.(); h.cleanup = null; }
        removed.forEach((inst) => unmount(inst));
        if (tree) { place(tree); nodes(tree).forEach((n) => { n.parentNode = root; }); }
        root.children = tree ? nodes(tree) : [];
        for (const { h, run } of effects) h.cleanup = run();
    }
    return { React, runtime, render, flush: () => { if (dirty) render(); } };
}

function createLibrary({ modules } = {}) {
    const body = new Node('body');
    const { React, runtime, render, flush } = createReact(body);
    const state = { hidden: false, scroll: 0, measured: 0 };
    const frames = [], idle = new Map(), observers = [];
    let nextId = 1;

    const isReal = (e) => e.classList.contains('card') && !('jfdBox' in e.dataset);
    const heightOf = (e) => (isReal(e) ? CARD.height : parseFloat(e.style.height) || 0);
    Node.prototype.measure = (e) => {
        state.measured++;
        return state.hidden || !e.parentNode ? { width: 0, height: 0 } : { width: CARD.width, height: heightOf(e) };
    };
    const list = () => body.children[0];
    function tops() {
        const result = new Map();
        let top = 0;
        const all = list()?.children || [];
        for (let i = 0; i < all.length; i += PER_ROW) {
            const row = all.slice(i, i + PER_ROW);
            const height = Math.max(...row.map(heightOf));
            for (const e of row) result.set(e, { top, bottom: top + height });
            top += height;
        }
        result.height = top;
        return result;
    }
    class Observer {
        constructor(callback, { rootMargin }) {
            const part = rootMargin.split(' ').map((m) => parseFloat(m) / 100 * HEIGHT);
            Object.assign(this, { callback, above: part[0], below: part[2], targets: new Map() });
            observers.push(this);
        }
        observe(t) { this.targets.set(t, undefined); }
        unobserve(t) { this.targets.delete(t); }
        check(at) {
            const entries = [];
            for (const [target, was] of this.targets) {
                const p = at.get(target);
                const isIntersecting = !state.hidden && !!p
                    && p.bottom >= state.scroll - this.above && p.top <= state.scroll + HEIGHT + this.below;
                if (isIntersecting !== was) {
                    this.targets.set(target, isIntersecting);
                    entries.push({ target, isIntersecting });
                }
            }
            if (entries.length) this.callback(entries);
        }
    }
    const factories = {
        1: function (m, exports) { exports.useState = 1; exports.useLayoutEffect = 1; },
        2: function (m, exports) { exports.jsx = 1; exports.jsxs = 1; }
    };
    const require = (id) => (modules || { 1: React, 2: runtime })[id];
    require.m = factories;
    const warnings = [];
    const page = createPage({
        scripts: ['deferredCards.js'],
        globals: {
            innerWidth: WIDTH, innerHeight: HEIGHT, IntersectionObserver: Observer, queueMicrotask,
            requestAnimationFrame: (fn) => frames.push(fn),
            requestIdleCallback: (fn) => { idle.set(nextId, fn); return nextId++; },
            cancelIdleCallback: (id) => idle.delete(id),
            webpackChunk: { push: ([, , run]) => run(require) },
            console: { warn: (...a) => warnings.push(a.join(' ')) }
        }
    });
    page.documentTarget.fire('DOMContentLoaded');

    const built = new Set();
    function Card({ item, cardOptions }) {
        built.add(item.Id);
        return runtime.jsx('div', {
            className: `card ${cardOptions.shape}Card`, 'data-id': item.Id, 'data-shape': cardOptions.shape,
            children: [runtime.jsx('div', { className: 'cardBox' })]
        });
    }
    // Like jellyfin-web's: the options are completed while rendering.
    function Cards({ items, cardOptions }) {
        cardOptions.shape = cardOptions.shape === 'auto' ? 'portrait' : cardOptions.shape;
        return items.map((item) => runtime.jsx(Card, { item, cardOptions }, item.Id));
    }
    return {
        body, state, runtime, Card, warnings, clock: page.clock,
        click: () => page.documentTarget.fire('pointerdown'),
        show(items, cardOptions = { shape: 'auto' }) {
            render(runtime.jsxs('div', {
                className: 'itemsContainer',
                children: [runtime.jsx(Cards, { items, cardOptions })]
            }));
        },
        render,
        async frame() {
            await null;
            frames.splice(0).forEach((fn) => fn());
            flush();
            const at = tops();
            observers.forEach((o) => o.check(at));
            await null;
        },
        async idle() {
            await null;
            const run = [...idle.values()];
            idle.clear();
            run.forEach((fn) => fn());
            flush();
            await null;
        },
        async finish() {
            for (let i = 0; i < 2000 && this.boxes().length; i++) { await this.frame(); await this.idle(); }
        },
        pending: () => frames.length + idle.size,
        built: () => built.size,
        ids: () => body.querySelectorAll('.card').map((e) => e.dataset.id),
        boxes: () => body.querySelectorAll('.card').filter((e) => !isReal(e)),
        visibleBoxes() {
            const at = tops();
            return this.boxes().filter((e) => at.get(e).bottom > state.scroll && at.get(e).top < state.scroll + HEIGHT);
        },
        height: () => tops().height
    };
}

const makeItems = (n, prefix = 'i') => Array.from({ length: n }, (_, i) => ({ Id: prefix + i }));
const idsOf = (items) => items.map((i) => i.Id);
const fullHeight = (n) => Math.ceil(n / PER_ROW) * CARD.height;

// multiSelect.js: every `.card` gets a checkbox in its `.cardBox`.
function startMultiSelect(page) {
    for (const card of page.body.querySelectorAll('.card')) {
        const panel = new Node('div');
        panel.className = 'itemSelectionPanel';
        const parent = card.querySelector('.cardBox');
        parent.classList.add('withMultiSelect');
        parent.appendChild(panel);
        panel.for = card.dataset.id;
    }
}

// shortcuts.js: the list to play is read from the page.
const playAllFromHere = (card) => card.parentNode
    .querySelectorAll(`.${card.className.split(' ')[0]}[data-id]`).map((e) => e.dataset.id);

test('the window is filled at once and the rest follows, in order and with the same length', async () => {
    const page = createLibrary();
    const items = makeItems(500);
    page.show(items);
    assert.equal(page.visibleBoxes().length, 0);
    assert.ok(page.built() <= 40, `${page.built()} cards built at once`);
    assert.equal(page.height(), fullHeight(500));
    await page.finish();
    assert.equal(page.boxes().length, 0);
    assert.equal(page.built(), 500);
    assert.deepEqual(page.ids(), idsOf(items));
    assert.equal(page.height(), fullHeight(500));
    assert.equal(page.pending(), 0);
});

test('a short list is built at once', () => {
    const page = createLibrary();
    page.show(makeItems(10));
    assert.equal(page.boxes().length, 0);
});

test('after a jump or a restored scroll position the view is filled first', async () => {
    const page = createLibrary();
    page.show(makeItems(2000));
    page.state.scroll = 50000;
    for (let i = 0; i < 12; i++) await page.frame();
    assert.equal(page.visibleBoxes().length, 0);
    assert.ok(page.built() < 300);
    assert.equal(page.height(), fullHeight(2000));
});

test('cards keep filling in while nothing but frames happen near the view, and idle time elsewhere', async () => {
    const page = createLibrary();
    page.show(makeItems(300));
    for (let i = 0; i < 50; i++) await page.frame();
    const near = page.built();
    assert.equal(page.visibleBoxes().length, 0);
    assert.ok(near < 300);
    await page.idle();
    assert.ok(page.built() > near);
});

test('nothing off screen is built right after a click, and filling goes on later', async () => {
    const page = createLibrary();
    page.show(makeItems(300));
    for (let i = 0; i < 50; i++) await page.frame();
    const before = page.built();
    page.clock.advance(5000);
    page.click();
    for (let i = 0; i < 20; i++) { page.clock.advance(45); await page.idle(); }
    assert.equal(page.built(), before);
    page.clock.advance(200);
    await page.finish();
    assert.equal(page.built(), 300);
});

test('sorting, filtering and paging while boxes wait', async () => {
    const page = createLibrary();
    let items = makeItems(400);
    page.show(items);
    await page.frame();
    items = items.reverse();
    page.show(items);
    assert.deepEqual(page.ids(), idsOf(items));
    await page.frame();
    items = items.filter((_, i) => i % 3 === 0);
    page.show(items);
    await page.frame();
    assert.deepEqual(page.ids(), idsOf(items));
    items = makeItems(300, 'page2-');
    page.show(items);
    assert.equal(page.visibleBoxes().length, 0);
    await page.finish();
    assert.deepEqual(page.ids(), idsOf(items));
    assert.equal(page.boxes().length, 0);
    assert.equal(page.height(), fullHeight(300));
});

test('built cards stay built when the list is loaded again', async () => {
    const page = createLibrary();
    page.show(makeItems(200));
    await page.finish();
    page.show(makeItems(200));
    assert.equal(page.boxes().length, 0);
});

test('nothing is built or left running after the page is left', async () => {
    const page = createLibrary();
    page.show(makeItems(400));
    await page.frame();
    const built = page.built();
    page.render(null);
    for (let i = 0; i < 5; i++) { await page.frame(); await page.idle(); }
    assert.equal(page.built(), built);
    assert.equal(page.pending(), 0);
});

test('a list that is hidden at first gets its full length once shown', async () => {
    const page = createLibrary();
    page.state.hidden = true;
    page.show(makeItems(3000));
    assert.ok(page.state.measured < 3000, `${page.state.measured} measurements`);
    await page.frame();
    page.state.hidden = false;
    for (let i = 0; i < 3; i++) await page.frame();
    assert.equal(page.height(), fullHeight(3000));
    assert.ok(page.built() < 200);
    await page.finish();
    assert.equal(page.boxes().length, 0);
});

test('options shared by two lists still give full length and every card', async () => {
    const page = createLibrary();
    const options = { shape: 'auto' };
    page.show(makeItems(300, 'a'), options);
    page.render(null);
    page.show(makeItems(300, 'b'), options);
    for (let i = 0; i < 6; i++) await page.frame();
    assert.equal(page.visibleBoxes().length, 0);
    assert.equal(page.height(), fullHeight(300));
    await page.finish();
    assert.deepEqual(page.ids(), idsOf(makeItems(300, 'b')));
});

test('late cards see options that were completed while rendering', async () => {
    const page = createLibrary();
    page.show(makeItems(100));
    await page.finish();
    assert.ok(page.body.querySelectorAll('.card').every((e) => e.dataset.shape === 'portrait'));
});

test('multi-select reaches every item, and checkboxes stay on their item', async () => {
    const page = createLibrary();
    page.show(makeItems(200));
    assert.ok(page.boxes().length > 0);
    startMultiSelect(page);
    await page.finish();
    const cards = page.body.querySelectorAll('.card');
    assert.equal(cards.length, 200);
    for (const card of cards) {
        assert.equal(card.querySelectorAll('.itemSelectionPanel').length, 1);
        assert.equal(card.querySelector('.itemSelectionPanel').for, card.dataset.id);
        assert.ok(card.querySelector('.cardBox').classList.contains('withMultiSelect'));
    }
});

test('"play all from here" has the whole list at any moment', async () => {
    const page = createLibrary();
    const items = makeItems(200);
    page.show(items);
    for (let i = 0; i < 4; i++) {
        assert.ok(page.boxes().length > 0);
        assert.deepEqual(playAllFromHere(page.body.querySelector('.card')), idsOf(items));
        await page.frame();
        await page.idle();
    }
});

test('only cards of a list are deferred', () => {
    const { runtime, Card } = createLibrary();
    const props = { item: { Id: 'x' }, cardOptions: {} };
    assert.notEqual(runtime.jsx(Card, props, 'x').type, Card);
    assert.equal(runtime.jsx(Card, props, 'x').key, 'x');
    assert.equal(runtime.jsx(Card, props, 'x').type, runtime.jsx(Card, props, 'y').type);
    assert.equal(runtime.jsx(Card, props).type, Card);
    assert.equal(runtime.jsx(Card, { item: {} }, 'x').type, Card);
    assert.equal(runtime.jsx(Card, { ...props, children: [] }, 'x').type, Card);
    assert.equal(runtime.jsx('div', props, 'x').type, 'div');
});

test('without React, or with a different one, the page is left as it is', () => {
    const jsx = () => {};
    for (const modules of [{}, { 1: {}, 2: { jsx } }, { 1: { useState() {} }, 2: {} }]) {
        const page = createLibrary({ modules });
        assert.equal(page.warnings.length, 1);
        if (modules[2]?.jsx) assert.equal(modules[2].jsx, jsx);
    }
});
