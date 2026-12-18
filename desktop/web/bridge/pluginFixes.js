// Works around a memory leak in the Home Screen Sections server plugin.
//
// Each time Home is shown, the plugin adds a window scroll listener named
// `hssScrollHandler` and never removes it. The listener holds on to its home
// page, so every old home page, posters and all, stays in memory: about 40 MB
// per visit. This keeps only as many of those listeners as there are home pages
// in the document (jellyfin-web may keep a hidden one to go back to), dropping
// the oldest. Without the plugin, or once it is fixed, this does nothing.
(function () {
    const LEAKY_HANDLER = 'hssScrollHandler';
    const add = EventTarget.prototype.addEventListener;
    const remove = EventTarget.prototype.removeEventListener;
    let kept = []; // [listener, options], oldest first

    const isLeaky = (type, listener) => type === 'scroll' && typeof listener === 'function'
        && listener.name === LEAKY_HANDLER;

    window.addEventListener = function (type, listener, options) {
        const result = add.apply(this, arguments);
        // The browser ignores a second add of the same listener, so it is kept once.
        if (isLeaky(type, listener) && !kept.some(([l]) => l === listener)) {
            kept.push([listener, options]);
            const pages = Math.max(1, document.querySelectorAll('.homeSectionsContainer').length);
            while (kept.length > pages) {
                const [old, oldOptions] = kept.shift();
                remove.call(window, 'scroll', old, oldOptions);
            }
        }
        return result;
    };
    window.removeEventListener = function (type, listener) {
        if (isLeaky(type, listener)) kept = kept.filter(([l]) => l !== listener);
        return remove.apply(this, arguments);
    };
})();
