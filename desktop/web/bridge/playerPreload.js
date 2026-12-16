// Fetches the code of the details page and the playback screen before it is
// needed.
//
// jellyfin-web downloads that code the first time a video has started. Until it
// has arrived the details page stays on top of the picture. This loads it once
// the first page has settled, through webpack's own loader, so pressing Play
// finds it ready. If a jellyfin-web release names its files differently,
// nothing is loaded early and playback works as it does without this.
(function () {
    const SETTLE_MS = 5000;
    const NEXT_SCREENS = /^(itemDetails|playback-video)/;

    function preload() {
        if (!window.webpackChunk) return;
        let require;
        // webpack hands its module loader to the third item of a chunk.
        window.webpackChunk.push([['jellyfin-desktop-preload'], {}, (r) => { require = r; }]);
        // `u` turns a chunk id into its file name; the ids are only listed in
        // the tables inside that function.
        const source = Function.prototype.toString.call(require.u);
        const ids = new Set([...source.matchAll(/["']?([\w-]+)["']?\s*:\s*["']/g)].map((m) => m[1]));
        for (const id of ids) {
            if (!NEXT_SCREENS.test(require.u(id))) continue;
            require.e(id).catch((e) => console.warn('[playerPreload] not loaded early:', e));
        }
    }

    window.addEventListener('load', () => setTimeout(() => requestIdleCallback(() => {
        try { preload(); } catch (e) { console.warn('[playerPreload] not available:', e); }
    }, { timeout: 5000 }), SETTLE_MS), { once: true });
})();
