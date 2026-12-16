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
// jellyfin-web then only uses 70% of the measured speed. That is sensible for a
// converted stream, but mpv buffers far ahead, so an original file that needs a
// bit more plays fine. The server is first asked with 85%; only if it would
// still convert the file does jellyfin-web's own request go out.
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

    const ORIGINAL_SHARE = 0.85 / 0.7;
    const isAuto = () => !Object.keys(localStorage)
        .some((k) => /^enableautobitratebitrate-Video-/.test(k) && localStorage.getItem(k) === 'false');

    const nativeFetch = window.fetch;
    window.fetch = async function (input, init) {
        const url = typeof input === 'string' ? input : '';
        const limit = /\/PlaybackInfo\?/i.test(url) && !/[?&]EnableDirectPlay=false/i.test(url)
            && Number(/[?&]MaxStreamingBitrate=(\d+)/i.exec(url)?.[1]);
        if (limit && isAuto()) {
            try {
                const raised = url.replace(/([?&]MaxStreamingBitrate=)\d+/i, '$1' + Math.round(limit * ORIGINAL_SHARE));
                const response = await nativeFetch.call(this, raised, init);
                const sources = response.ok && (await response.clone().json()).MediaSources;
                if (sources?.length && !sources.some((s) => s.TranscodingUrl)) return response;
            } catch { /* ask the usual way */ }
        }
        return nativeFetch.apply(this, arguments);
    };
})();
