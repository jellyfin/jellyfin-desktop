// Keeps the Auto quality from asking for less than the connection can carry.
//
// With the quality set to Auto, jellyfin-web downloads 0.5 MB once and decides
// from how long that took what quality to ask for, for the next hour. It does
// that while a library page is still being built. On a slow computer the page
// is then too busy to notice that the download is done, so a fast connection
// looks slow and the server is asked to convert 4K films down for no reason.
//
// This holds the test back until nothing has loaded or blocked the page for a
// moment. Starting playback waits for the result, so it ends the wait.
//
// Even then the test is too unreliable to choose the quality with: on the same
// connection it read anywhere from a quarter to over two thirds of the real
// speed, so the same film played in 4K one time and converted the next. With
// Auto, the server is therefore asked for the original file, and the player
// asks for a lighter version only if the original really can't keep up (see
// mpvVideoPlayer.js). The server's own limits for the user still apply.
(function () {
    const QUIET_MS = 500;
    const MAX_WAIT_MS = 8000;
    const PLAY = '.btnPlay, .btnResume, .btnReplay, .btnShuffle, .btnInstantMix,'
        + ' [data-action="play"], [data-action="resume"], [data-action="playallfromhere"]';

    let lastBusy = 0;
    const busy = () => { lastBusy = performance.now(); };
    try {
        new PerformanceObserver(busy).observe({ entryTypes: ['resource', 'longtask'] });
    } catch { return; }

    const held = new Set();
    const releaseAll = () => held.forEach((release) => release());
    const onInput = (e) => {
        if ((e.type !== 'keydown' || e.key === 'Enter') && e.target?.closest?.(PLAY)) releaseAll();
        else busy(); // something is about to load
    };
    document.addEventListener('pointerdown', onInput, true);
    document.addEventListener('keydown', onInput, true);

    const { open, send } = XMLHttpRequest.prototype;
    const firstTests = new WeakSet();
    XMLHttpRequest.prototype.open = function (method, url) {
        // The larger tests follow straight after this one.
        if (/\/Playback\/BitrateTest\?Size=500000$/i.test(String(url))) firstTests.add(this);
        else firstTests.delete(this);
        return open.apply(this, arguments);
    };
    XMLHttpRequest.prototype.send = function () {
        if (!firstTests.has(this)) return send.apply(this, arguments);
        firstTests.delete(this);
        const started = performance.now();
        busy();
        const timer = setInterval(() => {
            const now = performance.now();
            if (now - lastBusy >= QUIET_MS || now - started >= MAX_WAIT_MS) release();
        }, 100);
        const release = () => {
            clearInterval(timer);
            if (held.delete(release) && this.readyState === 1) send.apply(this, arguments);
        };
        held.add(release);
    };

    const ORIGINAL = 200000000;
    const HOLD_KEY = 'jellyfin-desktop-quality-held-until';
    // Shared with the video player, which steps down after real stalls.
    const quality = window.jfdQuality = {
        isAuto: () => !Object.keys(localStorage)
            .some((k) => /^enableautobitratebitrate-Video-/.test(k) && localStorage.getItem(k) === 'false'),
        // After a step down the measured speed is used for a while.
        hold(ms) { sessionStorage.setItem(HOLD_KEY, String(Date.now() + ms)); },
        held: () => Date.now() < Number(sessionStorage.getItem(HOLD_KEY) || 0),
        // The address and JSON body of a playback info request, asking for the original.
        raise(url, body) {
            if (!/\/PlaybackInfo(\?|$)/i.test(url) || !quality.isAuto() || quality.held()
                || /[?&]enableDirect(Play|Stream)=false/i.test(url)) return [url, body];
            url = url.replace(/([?&]maxStreamingBitrate=)\d+/i, '$1' + ORIGINAL);
            if (typeof body === 'string' && !/"Enable(DirectPlay|DirectStream)"\s*:\s*false/.test(body)) {
                body = body.replace(/("MaxStreamingBitrate"\s*:\s*)\d+/, '$1' + ORIGINAL);
            }
            return [url, body];
        }
    };

    const nativeFetch = window.fetch;
    window.fetch = function (input, init) {
        if (typeof input === 'string' && /\/PlaybackInfo/i.test(input)) {
            const [url, body] = quality.raise(input, init?.body);
            return nativeFetch.call(this, url, body === init?.body ? init : { ...init, body });
        }
        return nativeFetch.apply(this, arguments);
    };

    const urls = new WeakMap();
    const { open: plainOpen, send: plainSend } = XMLHttpRequest.prototype;
    XMLHttpRequest.prototype.open = function (method, url) {
        if (/\/PlaybackInfo/i.test(String(url))) {
            const args = [...arguments];
            args[1] = quality.raise(String(url), null)[0];
            urls.set(this, args[1]);
            return plainOpen.apply(this, args);
        }
        urls.delete(this);
        return plainOpen.apply(this, arguments);
    };
    XMLHttpRequest.prototype.send = function (body) {
        if (urls.has(this) && typeof body === 'string') {
            return plainSend.call(this, quality.raise(urls.get(this), body)[1]);
        }
        return plainSend.apply(this, arguments);
    };
})();
