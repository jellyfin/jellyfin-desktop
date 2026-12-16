// Shows the first screen of a library before building the rest of it.
//
// jellyfin-web's React library pages build every card in one go, and a card is
// about 27 elements. With a page size of "all" the page stays frozen until the
// last one is done. This builds the cards that fit the window first and puts an
// empty box of the same size in place of each of the others. Those are filled
// in small batches while the page is idle, nearest to the view first, so a
// moment later the page is exactly what jellyfin-web would have built.
//
// The card component is recognised by its props (`item` and `cardOptions`) and
// by having a key. If a jellyfin-web release changes that, or React can't be
// found, nothing is deferred and the pages work as they do without this.
//
// jellyfin-web also reads the cards from the page: multi-select puts a checkbox
// in the `.cardBox` of every `.card`, and "play all from here" collects their
// `data-id`. So a box has those too, and hands its checkbox on to its card.
(function () {
    // Cards off screen are never worth a delay the user can feel, so they are
    // built in slices of about this long, and not right after a click or key.
    const IDLE_SLICE_MS = 8;
    const MAX_IDLE_BATCH = 8;
    const INPUT_PAUSE_MS = 1000;
    const NEAR_BATCH = 12;
    const MIN_EAGER = 12;

    let cardSize = { width: 180, height: 320 }; // until one has been measured
    const claimed = new WeakMap(); // cardOptions, one per list -> cards built

    function claimEagerSlot(list) {
        const perRow = Math.max(1, Math.floor(window.innerWidth / cardSize.width));
        const rows = Math.ceil(window.innerHeight / cardSize.height);
        const count = claimed.get(list) || 0;
        claimed.set(list, count + 1);
        return count < Math.max(MIN_EAGER, perRow * rows);
    }

    const waiting = new Map(); // box -> function that builds its card, in page order
    const near = new Set();
    let scheduled = 0; // 0 no, 1 when idle, 2 next frame
    let handle = 0;
    let idleBatch = 2;
    let batch = null; // the one being built: { start, size, left }
    let lastInput = -Infinity;

    const onInput = () => { lastInput = performance.now(); };
    for (const name of ['pointerdown', 'keydown']) document.addEventListener(name, onInput, true);

    // React builds the cards some time after it was asked to, so how long a
    // batch takes is only known once its last card is there.
    function cardBuilt() {
        if (!batch || --batch.left > 0) return;
        const each = (performance.now() - batch.start) / batch.size;
        idleBatch = Math.max(1, Math.min(MAX_IDLE_BATCH, Math.floor(IDLE_SLICE_MS / Math.max(each, 0.1))));
        batch = null;
    }

    function buildBatch() {
        scheduled = 0;
        const pause = lastInput + INPUT_PAUSE_MS - performance.now();
        if (!near.size && pause > 0) {
            scheduled = 1;
            handle = 0;
            setTimeout(() => {
                if (scheduled === 1 && !handle) { scheduled = 0; schedule(); }
            }, pause);
            return;
        }
        let left = near.size ? NEAR_BATCH : idleBatch;
        const size = Math.min(left, near.size || waiting.size);
        batch = size ? { start: performance.now(), size, left: size } : null;
        for (const box of near.size ? [...near] : waiting.keys()) {
            if (left-- === 0) break;
            const build = waiting.get(box);
            forget(box);
            build?.();
        }
        schedule();
    }

    function schedule() {
        const wanted = near.size ? 2 : waiting.size ? 1 : 0;
        if (wanted <= scheduled) return;
        if (scheduled === 1 && handle) cancelIdleCallback(handle);
        scheduled = wanted;
        handle = wanted === 2
            ? requestAnimationFrame(buildBatch)
            : requestIdleCallback(buildBatch, { timeout: 2000 });
    }

    const watcher = new IntersectionObserver((entries) => {
        for (const { target, isIntersecting } of entries) {
            if (isIntersecting && waiting.has(target)) {
                if (!target.dataset.jfdBox) sizeBoxes(target.parentNode);
                near.add(target);
            } else {
                near.delete(target);
            }
        }
        schedule();
    }, { rootMargin: '100% 50% 150% 50%' });

    function forget(box) {
        waiting.delete(box);
        near.delete(box);
        watcher.unobserve(box);
    }

    // Gives the boxes of a list the size of its real cards. Their height varies
    // a little per row, so the average keeps the page length right. There is
    // nothing to measure while the list is hidden or has no real card yet; that
    // is tried again when a box comes near the view or the first card is built.
    let measured = null; // every box of a list asks, once per update is enough
    function sizeBoxes(parent) {
        if (measured === parent) return;
        measured = parent;
        queueMicrotask(() => { measured = null; });
        const cards = [...parent.children].filter((e) => !('jfdBox' in e.dataset));
        if (!cards.length) return;
        const width = cards[0].getBoundingClientRect().width;
        const height = cards.reduce((sum, e) => sum + e.getBoundingClientRect().height, 0) / cards.length;
        if (!width || !height) return;
        cardSize = { width, height };
        for (const box of parent.children) {
            if (!('jfdBox' in box.dataset) || box.dataset.jfdBox) continue;
            box.dataset.jfdBox = 'sized';
            box.className = cards[0].className;
            box.style.height = height + 'px';
            box.style.contain = 'strict';
        }
    }

    function replaceBox({ box, parent }, id) {
        const checkbox = box.querySelector('.itemSelectionPanel');
        const cardBox = checkbox && [...parent.children]
            .find((e) => e.dataset.id === id)?.querySelector('.cardBox');
        if (cardBox) {
            cardBox.classList.add('withMultiSelect');
            cardBox.appendChild(checkbox);
        }
        if (!box.dataset.jfdBox) sizeBoxes(parent);
    }

    function install(React, runtime) {
        const wrappers = new WeakMap(); // card component -> deferring component

        function deferring(Card) {
            let Deferred = wrappers.get(Card);
            if (Deferred) return Deferred;
            Deferred = function (props) {
                const [built, setBuilt] = React.useState(() => claimEagerSlot(props.cardOptions));
                const ref = React.useRef(null);
                const placeholder = React.useRef(null);
                React.useLayoutEffect(() => {
                    if (built) {
                        if (placeholder.current) replaceBox(placeholder.current, props.item.Id);
                        placeholder.current = null;
                        cardBuilt();
                        return;
                    }
                    const box = ref.current;
                    placeholder.current = { box, parent: box.parentNode };
                    if (!box.dataset.jfdBox) sizeBoxes(box.parentNode);
                    waiting.set(box, () => setBuilt(true));
                    watcher.observe(box);
                    schedule();
                    return () => forget(box);
                }, [built]);
                return built
                    ? React.createElement(Card, props)
                    : React.createElement('div',
                        { ref, className: 'card', 'data-id': props.item.Id, 'data-jfd-box': '' },
                        React.createElement('div', { className: 'cardBox' }));
            };
            wrappers.set(Card, Deferred);
            return Deferred;
        }

        const jsx = runtime.jsx;
        runtime.jsx = function (type, props, key) {
            if (key !== undefined && typeof type === 'function'
                && props && props.item && props.cardOptions && !props.children) {
                return jsx(deferring(type), props, key);
            }
            return jsx.apply(this, arguments);
        };
    }

    function findReact(require) {
        let react, runtime;
        for (const [id, factory] of Object.entries(require.m)) {
            const source = Function.prototype.toString.call(factory);
            if (source.length > 12000) continue; // both are small
            if (!runtime && /\.jsx\s*=/.test(source) && /\.jsxs\s*=/.test(source)) runtime = id;
            else if (!react && /\.useState\s*=/.test(source) && /\.useLayoutEffect\s*=/.test(source)) react = id;
            if (react && runtime) return [require(react), require(runtime)];
        }
        return null;
    }

    let done = false;
    function tryInstall() {
        if (done || !window.webpackChunk) return;
        done = true;
        try {
            let require;
            // webpack hands its module loader to the third item of a chunk.
            window.webpackChunk.push([['jellyfin-desktop'], {}, (r) => { require = r; }]);
            const found = require && require.m && findReact(require);
            if (found && found[0]?.useState && found[1]?.jsx) install(...found);
            else console.warn('[deferredCards] React not found, cards are built as usual');
        } catch (e) {
            console.warn('[deferredCards] not installed:', e);
        }
    }
    // The bundles have run by then, and nothing has been drawn yet.
    document.addEventListener('DOMContentLoaded', tryInstall, { once: true });
})();
