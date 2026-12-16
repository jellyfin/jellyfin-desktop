// Loads poster tiles further ahead and keeps them loaded.
//
// jellyfin-web lazy-loads card images through IntersectionObservers that only
// request an image once its tile is (almost) inside the viewport, so scrolling
// faster than the server answers always shows empty tiles. Two loaders exist:
//  - the React cards use react-lazy-load-image-component, whose shared
//    observers are created with `{ rootMargin: '<threshold>px' }` (100px by
//    default) and keep a tile once it has loaded;
//  - the older cardBuilder views use the in-house lazy loader (rootMargin
//    '50%', threshold 0), which also *empties* every image that leaves that
//    margin, so each return costs a request, a decode and a fade-in again.
// This runs before the page scripts and wraps the constructor: observers that
// match either signature get a margin of about three screens below, one above
// and most of a screen to the sides (for row scrollers), and the in-house
// loader additionally never sees the "left the viewport" entries that make it
// unload. Every other IntersectionObserver is left untouched.
//
// Requests can't be cancelled once the page has made them, so on a slow link
// hundreds of prefetches would hold up the posters actually on screen. Each
// loader therefore watches two areas: the page's own margin ("near") and the
// wide one ("far"). Near tiles always go first, prefetching only uses a few
// requests at a time, and tiles scrolled past before their turn are skipped.
(function () {
    const Native = window.IntersectionObserver;
    if (typeof Native !== 'function' || Native.__jfdWrapped) return;

    const AHEAD_MARGIN = '100% 75% 300% 75%'; // top right bottom left

    // react-lazy-load-image-component: `{ rootMargin: '100px' }`, nothing else.
    function isPixelLazyLoader(options) {
        return !!options
            && typeof options.rootMargin === 'string'
            && /^\d+px$/.test(options.rootMargin)
            && !options.root
            && options.threshold === undefined;
    }

    // jellyfin-web's lazyLoaderIntersectionObserver: `{ rootMargin: '50%', threshold: 0 }`.
    function isUnloadingLazyLoader(options) {
        return !!options
            && options.rootMargin === '50%'
            && !options.root
            && (options.threshold === 0 || options.threshold === undefined);
    }

    // Requests in flight up to which near tiles, or prefetches, are started.
    const NEAR_LIMIT = 24;
    const FAR_LIMIT = 8;
    // Failed images give no signal, so a request stops counting after this.
    const REQUEST_TIMEOUT_MS = 4000;

    // Shared by all loaders: a page has one per section.
    const nearQueue = new Map(); // target -> job, oldest first
    const farQueue = new Map();
    const inFlight = new Map(); // target -> { timer, parent }
    const requested = new WeakSet(); // handed to the page since entering "far"

    const isFilled = (job) => job.unloading && !job.target.hasAttribute('data-src');

    function finish(target) {
        const request = inFlight.get(target);
        if (!request) return;
        clearTimeout(request.timer);
        inFlight.delete(target);
        pump();
    }

    function start(job) {
        const target = job.target;
        nearQueue.delete(target);
        farQueue.delete(target);
        if (!target.isConnected || isFilled(job)) return;
        requested.add(target);
        clearTimeout(inFlight.get(target)?.timer);
        inFlight.set(target, {
            timer: setTimeout(() => finish(target), REQUEST_TIMEOUT_MS),
            parent: job.unloading ? null : target.parentNode
        });
        // The in-house loader removes data-src once the image has loaded.
        if (job.unloading) fillWatcher.observe(target, { attributes: true, attributeFilter: ['data-src'] });
        try {
            job.callback([job.entry], job.observer);
        } catch (e) {
            console.error('[lazyImages] loader failed:', e);
        }
    }

    function pump() {
        for (const job of nearQueue.values()) {
            if (inFlight.size >= NEAR_LIMIT) return;
            start(job);
        }
        for (const job of farQueue.values()) {
            if (inFlight.size >= FAR_LIMIT) return;
            start(job);
        }
    }

    const fillWatcher = new MutationObserver((mutations) => {
        for (const { target } of mutations) {
            if (!target.hasAttribute('data-src')) finish(target);
        }
    });

    // The React loader replaces its placeholder with an <img> in the same parent.
    const onImageDone = (e) => {
        if (e.target.tagName !== 'IMG') return;
        for (const [target, request] of inFlight) {
            if (request.parent && request.parent === e.target.parentNode) {
                finish(target);
                return;
            }
        }
    };
    // On document, because the load event of an element never reaches window.
    document.addEventListener('load', onImageDone, true);
    document.addEventListener('error', onImageDone, true);

    function createLoader(callback, options, unloading) {
        const observer = Object.create(Native.prototype);
        const forget = (target) => {
            for (const queue of [nearQueue, farQueue]) {
                if (queue.get(target)?.observer === observer) queue.delete(target);
            }
        };
        const onEntries = (isNear) => (entries) => {
            for (const entry of entries) {
                const target = entry.target;
                if (!entry.isIntersecting) {
                    if (!isNear) {
                        forget(target);
                        requested.delete(target);
                    } else if (nearQueue.has(target)) {
                        farQueue.set(target, nearQueue.get(target));
                        nearQueue.delete(target);
                    }
                    continue;
                }
                const job = { target, entry, callback, observer, unloading };
                if (isFilled(job)) {
                    // Already filled: nothing left for the page to do here.
                    observer.unobserve(target);
                } else if (requested.has(target)) {
                    // Already on its way.
                } else if (isNear) {
                    farQueue.delete(target);
                    nearQueue.set(target, job);
                } else if (!nearQueue.has(target)) {
                    farQueue.set(target, job);
                }
            }
            pump();
        };
        // Created in this order so that near entries are handled first.
        const near = new Native(onEntries(true), options);
        const far = new Native(onEntries(false), Object.assign({}, options, { rootMargin: AHEAD_MARGIN }));
        return Object.defineProperties(observer, {
            root: { value: null },
            rootMargin: { value: far.rootMargin },
            thresholds: { value: far.thresholds },
            observe: { value(target) {
                requested.delete(target);
                near.observe(target);
                far.observe(target);
            } },
            unobserve: { value(target) {
                near.unobserve(target);
                far.unobserve(target);
                forget(target);
            } },
            disconnect: { value() {
                near.disconnect();
                far.disconnect();
                for (const queue of [nearQueue, farQueue]) {
                    for (const [target, job] of queue) {
                        if (job.observer === observer) queue.delete(target);
                    }
                }
            } },
            takeRecords: { value: () => near.takeRecords() }
        });
    }

    function Wrapped(callback, options) {
        const unloading = isUnloadingLazyLoader(options);
        return unloading || isPixelLazyLoader(options)
            ? createLoader(callback, options, unloading)
            : new Native(callback, options);
    }
    Wrapped.prototype = Native.prototype;
    Wrapped.__jfdWrapped = true;
    window.IntersectionObserver = Wrapped;
})();
