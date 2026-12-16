// Asks for everything the home screen needs at once.
//
// The home screen loads in steps: each request is only sent when the one before
// has been answered, so every step costs a round trip to the server. What it
// asks for hardly changes between visits. This remembers the requests of the
// last visit and sends them together as soon as the home screen is opened, and
// gives the page those answers when it gets to asking for them.
//
// Answers are never kept for a later visit: each one was requested during the
// visit that uses it. Anything that doesn't match exactly goes to the server as
// usual, and so does everything shortly after something was changed there (for
// example watch progress).
(function () {
    const nativeFetch = window.fetch;
    if (typeof nativeFetch !== 'function') return;

    const STORE = 'jellyfin-desktop-home-requests';
    const MAX_REQUESTS = 40;
    const RECORD_MS = { launch: 10000, visit: 3000 };
    const USABLE_MS = 15000;
    const SHARED_MS = 2000; // for others asking the same, after the first use
    const CHANGE_QUIET_MS = 5000;

    const now = () => performance.now();
    // Signed-in servers. What is remembered names the server and user instead of
    // holding the token, so a token is only ever sent where the page itself sent
    // it, and nothing is sent again for a user who has been switched away from.
    const signedIn = () => {
        try {
            return JSON.parse(localStorage.getItem('jellyfin_credentials'))
                .Servers.filter((s) => s.Id && s.AccessToken)
                .map((s) => ({ mark: `{token:${s.Id}/${s.UserId}}`, token: s.AccessToken }));
        } catch { return []; }
    };
    const readStore = () => {
        try { return JSON.parse(localStorage.getItem(STORE)) || {}; } catch { return {}; }
    };
    const onHome = () => /\/web\/(index\.html)?$/.test(location.pathname)
        && /^(#\/?|#\/home(\.html)?(\?.*)?)?$/.test(location.hash);

    let ready = new Map(); // key -> { answer, until }
    const hashes = new Map(); // the page's PageHash -> the one already sent
    let lastChange = -Infinity;
    let recording = null;

    // The Home Screen Sections plugin makes up a PageHash per visit.
    const withoutHash = (url) => url.replace(/([?&]PageHash=)[^&]*/i, '$1');
    const pageHash = (url) => /[?&]PageHash=([^&]+)/i.exec(url)?.[1];
    const keyOf = (url, headers) => withoutHash(url) + '\n' + JSON.stringify(headers);

    // Header list with the token cut out, or null when it can't be stored safely.
    function describeHeaders(request) {
        const servers = signedIn();
        const list = [];
        if (servers.some(({ token }) => request.url.includes(token))) return null;
        for (let [name, value] of request.headers) {
            for (const { mark, token } of servers) value = value.split(token).join(mark);
            if (/token|auth|key|secret/i.test(name + value) && !value.includes('{token:')) return null;
            list.push([name, value]);
        }
        return list.sort((a, b) => (a[0] < b[0] ? -1 : 1));
    }

    const isCandidate = (request) => {
        const url = new URL(request.url);
        return request.method === 'GET'
            && url.origin === location.origin
            && !/\/web\/|\/Images\/|\/BitrateTest|\/Section\/.*[?&]Page=/i.test(url.pathname + url.search)
            && !/api_?key|token/i.test(url.search)
            // A time of day (Next Up has one) is different on every visit.
            && !/\d-\d\dT\d\d(:|%3A)/i.test(url.search)
            && request.cache === 'default';
    };

    function start(kind) {
        if (recording) save(recording, true);
        ready = new Map();
        const servers = signedIn();
        if (!onHome() || !servers.length) return;
        const record = { kind, until: now() + RECORD_MS[kind], list: [], keys: new Set() };
        recording = record;
        setTimeout(() => save(record), RECORD_MS[kind]);
        if (now() - lastChange < CHANGE_QUIET_MS) return;
        const sentHash = crypto.randomUUID?.();
        for (const { url, headers } of readStore()[kind] || []) {
            if (/PageHash=/i.test(url) && !sentHash) continue;
            const filled = headers.map(([name, value]) => [name,
                servers.reduce((v, { mark, token }) => v.split(mark).join(token), value)]);
            if (filled.some(([, value]) => value.includes('{token:'))) continue; // signed out there
            const address = url.replace(/([?&]PageHash=)/i, '$1' + sentHash);
            const answer = nativeFetch.call(window, address, {
                headers: filled,
                credentials: 'same-origin'
            }).then((r) => (r.ok ? r : null), () => null);
            ready.set(keyOf(url, headers), { answer, until: now() + USABLE_MS, hash: pageHash(address) });
        }
    }

    function save(record, leftEarly) {
        if (recording !== record) return;
        recording = null;
        const store = readStore();
        if (leftEarly && (store[record.kind] || !record.list.length)) return; // may be incomplete
        if (JSON.stringify(store[record.kind]) === JSON.stringify(record.list)) return;
        store[record.kind] = record.list;
        try { localStorage.setItem(STORE, JSON.stringify(store)); } catch { /* full: no warm-up */ }
    }

    const isChange = (method, url) => !/^(GET|HEAD|OPTIONS)$/i.test(method || 'GET')
        // Sent on every launch, changes nothing that is shown.
        && !/\/Sessions\/Capabilities|\/ClientLog\//i.test(String(url));

    // Called when a change is sent and again when it is done: what was asked for
    // in between may or may not include it.
    function noteChange() {
        lastChange = now();
        ready.clear();
    }

    function abortable(promise, signal) {
        if (!signal) return promise;
        return new Promise((resolve, reject) => {
            const abort = () => reject(signal.reason);
            if (signal.aborted) abort();
            signal.addEventListener('abort', abort, { once: true });
            promise.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
        });
    }

    window.fetch = function (input, init) {
        let request;
        try {
            const method = init?.method || input?.method || 'GET';
            if (isChange(method, input?.url || input)) {
                noteChange();
                const sent = nativeFetch.apply(this, arguments);
                sent.then(noteChange, noteChange);
                return sent;
            }
            if ((!ready.size && !recording && !hashes.size) || method.toUpperCase() !== 'GET') {
                return nativeFetch.apply(this, arguments);
            }
            request = new Request(input, init);
            if (!isCandidate(request)) return nativeFetch.apply(this, arguments);
        } catch {
            return nativeFetch.apply(this, arguments);
        }

        // Later pages of a visit have to name the PageHash the first one used.
        const hash = pageHash(request.url);
        const send = () => (hashes.has(hash)
            ? nativeFetch.call(window, new Request(request.url.replace(hash, hashes.get(hash)), request))
            : nativeFetch.call(this, input, init));

        const headers = describeHeaders(request);
        if (!headers) return send();
        const key = keyOf(request.url, headers);
        if (recording && now() < recording.until && !recording.keys.has(key)
            && recording.list.length < MAX_REQUESTS) {
            recording.keys.add(key);
            recording.list.push({ url: withoutHash(request.url), headers });
        }

        const prepared = ready.get(key);
        if (!prepared || now() > prepared.until) return send();
        prepared.until = Math.min(prepared.until, now() + SHARED_MS);
        if (hash && prepared.hash) {
            hashes.set(hash, prepared.hash);
            if (hashes.size > 5) hashes.delete(hashes.keys().next().value);
        }
        return abortable(prepared.answer.then((r) => (r ? r.clone() : send())), init?.signal || input?.signal);
    };

    const open = XMLHttpRequest.prototype.open;
    XMLHttpRequest.prototype.open = function (method, url) {
        if (isChange(method, url)) {
            noteChange();
            this.addEventListener('loadend', noteChange, { once: true });
        }
        return open.apply(this, arguments);
    };

    // Called from inside the page's navigation, which has to go on regardless.
    function tryStart(kind) {
        try { start(kind); } catch (e) { console.warn('[homeWarmup]', e); }
    }

    // The router changes the address without an event for most navigation.
    let wasHome = onHome();
    const onNavigate = () => {
        const isHome = onHome();
        if (isHome !== wasHome) {
            wasHome = isHome;
            tryStart('visit');
        }
    };
    for (const name of ['pushState', 'replaceState']) {
        const native = history[name];
        history[name] = function () {
            const result = native.apply(this, arguments);
            onNavigate();
            return result;
        };
    }
    window.addEventListener('popstate', onNavigate);
    window.addEventListener('hashchange', onNavigate);
    tryStart('launch');
})();
