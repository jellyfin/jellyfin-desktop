// Opens the home screen again and again with the real homeWarmup.js against a
// small fake server, and looks at what reaches the server and the page.
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage } = require('./harness.js');

const ORIGIN = 'http://server:8096';
const STORE = 'jellyfin-desktop-home-requests';
const ann = { Id: 'srv1', UserId: 'ann', AccessToken: 'secret-ann' };
const bob = { Id: 'srv1', UserId: 'bob', AccessToken: 'secret-bob' };

const settle = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)); };

// One client. `open()` loads the page anew, with the same localStorage.
function createClient({ servers = [ann], quota = Infinity, noStorage = false } = {}) {
    const saved = new Map([['jellyfin_credentials', JSON.stringify({ Servers: servers })]]);
    const localStorage = {
        getItem: (k) => saved.get(k) ?? null,
        setItem(k, v) { if (v.length > quota) throw new Error('QuotaExceededError'); saved.set(k, v); }
    };
    const client = {
        saved,
        signIn: (...list) => saved.set('jellyfin_credentials', JSON.stringify({ Servers: list })),
        open
    };
    return client;

    function open(hash = '#/home') {
        const sent = []; // everything that reached the server
        const server = { version: 1, respond: null };
        const location = { origin: ORIGIN, pathname: '/web/', hash };
        class PageRequest extends Request {
            constructor(input, init) {
                super(typeof input === 'string' ? new URL(input, ORIGIN + '/web/').href : input, init);
            }
        }
        class FakeXhr extends EventTarget {
            open(method, url) { sent.push({ method, url, xhr: true }); }
            finish() { this.dispatchEvent(new Event('loadend')); }
        }
        const globals = {
            location, URL, Request: PageRequest, XMLHttpRequest: FakeXhr, crypto: globalThis.crypto,
            history: {
                pushState(_s, _t, url) { location.hash = url; },
                replaceState(_s, _t, url) { location.hash = url; }
            },
            fetch(input, init) {
                const request = new PageRequest(input, init);
                const entry = { method: request.method, url: request.url, headers: Object.fromEntries(request.headers) };
                sent.push(entry);
                return server.respond?.(entry, sent.length)
                    ?? Promise.resolve(new Response(JSON.stringify({ version: server.version, url: request.url })));
            }
        };
        if (!noStorage) globals.localStorage = localStorage;
        const page = createPage({ scripts: ['homeWarmup.js'], globals });
        const { window, clock } = page;
        const auth = () => {
            const token = JSON.parse(saved.get('jellyfin_credentials')).Servers[0]?.AccessToken;
            return { Authorization: `MediaBrowser Client="x", Token="${token}"`, accept: 'application/json' };
        };
        return {
            window, clock, sent, server, auth,
            go: (to) => window.history.pushState(null, '', to),
            get: (path, init) => window.fetch(ORIGIN + path, { headers: auth(), ...init }),
            json: async (path, init) => (await window.fetch(ORIGIN + path, { headers: auth(), ...init })).json(),
            change: (path = '/UserPlayedItems/1') => window.fetch(ORIGIN + path, { method: 'POST', headers: auth() }),
            gets: (part = '') => sent.filter((r) => r.method === 'GET' && r.url.includes(part))
        };
    }
}

// A client that has been on the home screen before.
async function warmClient(paths = ['/Items/Resume', '/Users/Me'], options) {
    const client = createClient(options);
    const page = client.open();
    for (const path of paths) await page.json(path);
    page.clock.advance(20000);
    assert.ok(client.saved.get(STORE), 'the visit was remembered');
    return client;
}

test('the next launch asks for everything at once and the page gets those answers', async () => {
    const client = await warmClient();
    const page = client.open();
    assert.equal(page.gets().length, 2);
    assert.equal(page.sent[0].headers.authorization, 'MediaBrowser Client="x", Token="secret-ann"');
    assert.equal((await page.json('/Items/Resume')).version, 1);
    assert.equal((await page.json('/Users/Me')).version, 1);
    assert.equal(page.gets().length, 2);
});

test('each visit of the home screen is warmed up like the visit before', async () => {
    const page = createClient().open('#/movies');
    for (let visit = 1; visit <= 2; visit++) {
        page.go('#/home');
        const before = page.sent.length;
        await page.json('/Items/Resume');
        assert.equal(page.sent.length, before + (visit === 1 ? 1 : 0));
        assert.equal(page.sent.length, visit);
        page.clock.advance(5000);
        page.go('#/movies');
    }
});

test('a visit that asks for nothing stops the warm-up of the next ones', async () => {
    const page = createClient().open('#/movies');
    page.go('#/home');
    await page.json('/Items/Resume');
    page.clock.advance(5000);
    for (let i = 0; i < 4; i++) {
        page.go('#/movies');
        page.go('#/home');
        page.clock.advance(5000);
    }
    assert.ok(page.sent.length <= 2, `${page.sent.length} requests`);
});

test('no token is ever stored', async () => {
    const client = await warmClient();
    const page = client.open('#/home');
    await page.get('/a', { headers: { 'X-Emby-Token': 'secret-ann' } });
    await page.get('/b', { headers: { Authorization: 'MediaBrowser Token="not-known"' } });
    await page.get('/c', { headers: { 'X-Api-Key': 'not-known' } });
    await page.get('/d?api_key=secret-ann');
    await page.get('/e?ApiKey=not-known');
    await page.get('/f?x=secret-ann');
    page.clock.advance(20000);
    const stored = client.saved.get(STORE);
    assert.ok(stored.includes('/a'));
    for (const secret of ['secret-ann', 'not-known']) assert.ok(!stored.includes(secret), secret);
});

test('requests to other servers are left alone', async () => {
    const client = createClient({ servers: [ann, { Id: 'srv2', UserId: 'x', AccessToken: 'secret-two' }] });
    const page = client.open();
    await page.window.fetch('http://other:8096/Items', { headers: { 'X-Emby-Token': 'secret-two' } });
    await page.json('/Items');
    page.clock.advance(20000);
    const next = client.open();
    assert.deepEqual(next.sent.map((r) => r.url), [ORIGIN + '/Items']);
    assert.ok(!JSON.stringify(next.sent).includes('secret-two'));
});

test('nothing is sent after signing out or for a previous user', async () => {
    const client = await warmClient(['/Users/ann/Items', '/Users/Me']);
    client.signIn({ Id: 'srv1' });
    assert.equal(client.open().sent.length, 0);
    client.signIn(bob);
    const page = client.open();
    assert.equal(page.sent.length, 0);
    await page.json('/Users/Me');
    assert.match(page.sent[0].headers.authorization, /secret-bob/);
});

test('a renewed token of the same user is the one that is sent', async () => {
    const client = await warmClient();
    client.signIn({ ...ann, AccessToken: 'secret-new' });
    const page = client.open();
    assert.equal(page.sent.length, 2);
    assert.ok(page.sent.every((r) => r.headers.authorization.includes('secret-new')));
});

test('an answer for one user is never given to another', async () => {
    const client = await warmClient(['/Users/Me']);
    const page = client.open();
    client.signIn(bob);
    await page.json('/Users/Me');
    assert.equal(page.sent.length, 2);
    assert.match(page.sent[1].headers.authorization, /secret-bob/);
});

for (const how of ['fetch', 'XMLHttpRequest']) {
    test(`after a change by ${how} the page gets fresh answers`, async () => {
        const client = await warmClient();
        const page = client.open();
        await settle();
        if (how === 'fetch') await page.change();
        else new page.window.XMLHttpRequest().open('DELETE', ORIGIN + '/UserFavoriteItems/1');
        page.server.version = 2;
        assert.equal((await page.json('/Items/Resume')).version, 2);
    });

    test(`a slow change by ${how} makes answers requested meanwhile unusable`, async () => {
        const client = await warmClient();
        const page = client.open('#/video');
        let finish;
        if (how === 'fetch') {
            page.server.respond = (r) => (r.method === 'POST' ? new Promise((done) => { finish = () => done(new Response('')); }) : null);
            page.change('/Sessions/Playing/Stopped');
        } else {
            const xhr = new page.window.XMLHttpRequest();
            xhr.open('POST', ORIGIN + '/Sessions/Playing/Stopped');
            finish = () => xhr.finish();
        }
        // Something to send for a visit as well.
        client.saved.set(STORE, JSON.stringify({ visit: JSON.parse(client.saved.get(STORE)).launch }));
        page.clock.advance(6000);
        page.go('#/home');
        assert.equal(page.gets().length, 2, 'warmed up, the change was sent long ago');
        page.server.version = 2;
        finish();
        await settle();
        assert.equal((await page.json('/Items/Resume')).version, 2);
    });
}

test('opening the home screen right after a change sends nothing ahead', async () => {
    const client = await warmClient();
    const store = JSON.parse(client.saved.get(STORE));
    client.saved.set(STORE, JSON.stringify({ ...store, visit: store.launch }));
    const page = client.open('#/video');
    await page.change('/Sessions/Playing/Stopped');
    page.go('#/home');
    assert.equal(page.gets().length, 0);
});

test('reporting capabilities and logs is not a change', async () => {
    const client = await warmClient();
    const page = client.open();
    await page.change('/Sessions/Capabilities/Full');
    await page.json('/Items/Resume');
    assert.equal(page.gets('/Items/Resume').length, 1);
});

test('callers asking together share an answer, a later refresh gets a new one', async () => {
    const client = await warmClient();
    const page = client.open();
    const answers = await Promise.all([page.json('/Items/Resume'), page.json('/Items/Resume')]);
    assert.deepEqual(answers.map((a) => a.version), [1, 1]);
    assert.equal(page.gets('/Items/Resume').length, 1);
    page.server.version = 2;
    page.clock.advance(5000);
    assert.equal((await page.json('/Items/Resume')).version, 2);
});

test('answers are not used long after they were requested', async () => {
    const client = await warmClient();
    const page = client.open();
    page.server.version = 2;
    page.clock.advance(16000);
    assert.equal((await page.json('/Items/Resume')).version, 2);
});

test('a request that asks to skip caches goes to the server', async () => {
    const client = await warmClient();
    const page = client.open();
    page.server.version = 2;
    for (const cache of ['no-store', 'reload', 'no-cache']) {
        assert.equal((await page.json('/Items/Resume', { cache })).version, 2, cache);
    }
});

test('other headers or another address are not a match', async () => {
    const client = await warmClient();
    const page = client.open();
    await page.json('/Items/Resume?Limit=2');
    await page.json('/Items/Resume', { headers: { ...page.auth(), accept: 'text/plain' } });
    assert.equal(page.gets().length, 4);
});

for (const [name, respond] of Object.entries({
    'an error': () => Promise.resolve(new Response('', { status: 500 })),
    'no connection': () => Promise.reject(new TypeError('Failed to fetch'))
})) {
    test(`a prepared request that gets ${name} is made again once`, async () => {
        const client = await warmClient(['/Items/Resume']);
        // The very first request is sent while the page loads.
        const page = client.open('#/login');
        const store = JSON.parse(client.saved.get(STORE));
        client.saved.set(STORE, JSON.stringify({ visit: store.launch }));
        page.server.respond = (_r, nth) => (nth === 1 ? respond() : null);
        page.go('#/home');
        assert.equal((await page.json('/Items/Resume')).version, 1);
        assert.equal(page.sent.length, 2);

        page.server.respond = respond;
        page.go('#/login');
        page.go('#/home');
        const before = page.sent.length;
        await page.get('/Items/Resume').then((r) => assert.equal(r.status, 500), (e) => assert.match(e.message, /Failed/));
        assert.equal(page.sent.length, before + 1);
    });
}

test('a Request object works like an address', async () => {
    const client = await warmClient();
    const page = client.open();
    const request = new page.window.Request(ORIGIN + '/Items/Resume', { headers: page.auth() });
    assert.equal((await (await page.window.fetch(request)).json()).version, 1);
    assert.equal(page.gets().length, 2);
});

test('a POST given as a Request keeps its body and counts as a change', async () => {
    const client = await warmClient();
    const page = client.open();
    const request = new page.window.Request(ORIGIN + '/Items/1', { method: 'POST', body: 'x' });
    await page.window.fetch(request);
    assert.equal(page.sent.at(-1).method, 'POST');
    page.server.version = 2;
    assert.equal((await page.json('/Items/Resume')).version, 2);
});

test('an abort signal ends the wait for a prepared answer', async () => {
    const client = await warmClient();
    const unhandled = [];
    const note = (e) => unhandled.push(e);
    process.on('unhandledRejection', note);
    const page = client.open();
    const abort = new AbortController();
    const answer = page.get('/Items/Resume', { signal: abort.signal });
    abort.abort();
    await assert.rejects(answer, { name: 'AbortError' });
    await assert.rejects(page.get('/Users/Me', { signal: abort.signal }), { name: 'AbortError' });
    await settle();
    process.off('unhandledRejection', note);
    assert.deepEqual(unhandled, []);
    // Another caller of the same is not affected.
    assert.equal((await page.json('/Items/Resume')).version, 1);
});

const sections = (page, hash) => `/HomeScreen/Sections?Page=${page}&PageHash=${hash}`;
const sentHash = (r) => /PageHash=([^&]+)/.exec(r.url)[1];

test('later pages name the PageHash the first page was requested with', async () => {
    const client = await warmClient([sections(1, 'visit-1')]);
    const page = client.open();
    const prepared = sentHash(page.sent[0]);
    assert.notEqual(prepared, 'visit-1');
    await page.json(sections(1, 'visit-2'));
    assert.equal(page.sent.length, 1);
    await page.json(sections(2, 'visit-2'));
    // As a Request, long after, and with its headers.
    page.clock.advance(60000);
    await page.window.fetch(new page.window.Request(ORIGIN + sections(3, 'visit-2'), { headers: page.auth() }));
    for (const request of page.sent.slice(1)) {
        assert.equal(sentHash(request), prepared);
        assert.match(request.headers.authorization, /secret-ann/);
    }
    assert.equal(page.sent.length, 3);
});

test('a PageHash that got no prepared answer is passed on as it is', async () => {
    const client = await warmClient([sections(1, 'visit-1')]);
    const page = client.open();
    await page.change();
    await page.json(sections(1, 'visit-2'));
    await page.json(sections(2, 'visit-2'));
    assert.deepEqual(page.gets().slice(1).map(sentHash), ['visit-2', 'visit-2']);
});

test('later pages keep working after many visits', async () => {
    const client = await warmClient([sections(1, 'first')]);
    const page = client.open('#/movies');
    for (let i = 0; i < 30; i++) {
        page.go('#/home');
        const start = page.sent.length - 1;
        await page.json(sections(1, 'visit-' + i));
        page.clock.advance(5000);
        await page.json(sections(2, 'visit-' + i));
        if (i) assert.equal(sentHash(page.sent.at(-1)), sentHash(page.sent[start]));
        page.go('#/movies');
    }
});

test('files of the web client, images and changing addresses are not remembered', async () => {
    const client = createClient();
    const page = client.open();
    for (const path of ['/web/config.json', '/base/web/config.json', '/Items/1/Images/Primary',
        '/Shows/NextUp?NextUpDateCutoff=2025-12-16T14%3A31%3A38.123Z', '/Items']) await page.json(path);
    page.clock.advance(20000);
    assert.deepEqual(client.open().sent.map((r) => r.url), [ORIGIN + '/Items']);
});

test('works without storage, with a full one and with unusable contents', async () => {
    for (const options of [{ noStorage: true }, { quota: 10 }]) {
        const client = createClient(options);
        for (let i = 0; i < 2; i++) {
            const page = client.open();
            assert.equal((await page.json('/Items')).version, 1);
            page.clock.advance(20000);
            assert.equal(page.sent.length, 1);
        }
    }
    for (const contents of ['{', 'null', '7', '{"launch":7,"visit":7}', '{"launch":[{}],"visit":[null]}']) {
        const client = createClient();
        client.saved.set(STORE, contents);
        const page = client.open();
        page.go('#/movies');
        page.go('#/home');
        assert.equal(page.window.location.hash, '#/home');
        assert.equal((await page.json('/Items')).version, 1, contents);
    }
});
