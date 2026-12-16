'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const {
    createPage, createPlaybackManager, createVideoPlayer, playOptions, Events, hasBaseline, flush
} = require('./harness.js');

// Runs `measure` on the old and the new scripts and checks both results.
function compare(name, measure, before, after) {
    test(name + ' (before)', { skip: !hasBaseline && 'baseline commit not available' }, async (t) => {
        const result = await measure(true);
        t.diagnostic(JSON.stringify(result));
        assert.deepEqual(result, before);
    });
    test(name, async (t) => {
        const result = await measure(false);
        t.diagnostic(JSON.stringify(result));
        assert.deepEqual(result, after);
    });
}

// ---- players

// Counts live connections per signal by wrapping connect/disconnect.
function trackSignals(api) {
    const live = new Map();
    for (const signal of Object.values(api.player)) {
        if (!signal.connect) continue;
        const set = new Set();
        live.set(signal, set);
        const { connect, disconnect } = signal;
        signal.connect = (fn) => { set.add(fn); connect(fn); };
        signal.disconnect = (fn) => { set.delete(fn); disconnect(fn); };
    }
    return () => [...live.values()].reduce((n, s) => n + s.size, 0);
}

compare('video player handlers after 10 playbacks', async (baseline) => {
    const page = createPage({ baseline, scripts: ['api.js', 'mpvVideoPlayer.js'] });
    const live = trackSignals(page.window.api);
    const { player, calls } = createVideoPlayer(page);
    let whilePlaying, showsPerBuffering;
    for (let i = 0; i < 10; i++) {
        await player.play(playOptions);
        page.emit('player:playing');
        whilePlaying = live();
        calls.show = 0;
        page.emit('player:buffering', 10);
        showsPerBuffering = calls.show;
        await player.stop(true);
    }
    return { whilePlaying, showsPerBuffering, afterDestroy: live() };
},
{ whilePlaying: 87, showsPerBuffering: 10, afterDestroy: 80 },
{ whilePlaying: 15, showsPerBuffering: 1, afterDestroy: 0 });

const audioClean = { whilePlaying: 7, afterDestroy: 0 };
compare('audio player handlers after 10 playbacks', async (baseline) => {
    const page = createPage({ baseline, scripts: ['api.js', 'mpvAudioPlayer.js'] });
    const live = trackSignals(page.window.api);
    const player = new page.window._mpvAudioPlayer({ events: Events, appHost: {}, appSettings: { get: () => 1, set() {} } });
    let whilePlaying;
    for (let i = 0; i < 10; i++) {
        await player.play(playOptions);
        page.emit('player:playing');
        whilePlaying = live();
        player.destroy();
    }
    return { whilePlaying, afterDestroy: live() };
}, audioClean, audioClean);

// ---- input plugin

async function startPlayback(baseline) {
    const page = createPage({ baseline, scripts: ['api.js', 'mpvVideoPlayer.js', 'inputPlugin.js'] });
    const manager = createPlaybackManager();
    const { player } = createVideoPlayer(page);
    const plugin = new page.window._inputPlugin({ inputManager: {}, playbackManager: manager });
    await flush();
    await player.play(playOptions);
    manager.start(player);
    page.emit('player:updateDuration', 3600000);
    page.emit('player:playing');
    let position = 60000;
    page.emit('player:positionUpdate', position);
    page.invokes.length = 0;
    return {
        page, manager, player, plugin,
        // Like the native side: a position every 200 ms.
        play(ms, rate = 1) {
            for (let t = 0; t < ms; t += 200) {
                page.clock.advance(200);
                page.emit('player:positionUpdate', position += 200 * rate);
            }
        },
        jumpTo(ms) { page.emit('player:positionUpdate', position = ms); },
        positions: () => page.invokes.filter((i) => i.cmd === 'player_notify_position')
    };
}

compare('IPC calls in 60 s of playback', async (baseline) => {
    const s = await startPlayback(baseline);
    s.play(60000);
    return { position: s.positions().length, total: s.page.total() };
}, { position: 420, total: 420 }, { position: 60, total: 60 });

compare('IPC calls in 60 s of pause', async (baseline) => {
    const s = await startPlayback(baseline);
    s.page.emit('player:paused');
    s.page.invokes.length = 0;
    s.page.clock.advance(60000);
    return s.page.total();
}, 120, 0);

compare('timers left after another item replaced the current one', async (baseline) => {
    const s = await startPlayback(baseline);
    s.manager.stop({ onPlayer: false });
    return s.page.clock.active;
}, 2, 0);

compare('player handlers after switching players 10 times, and after destroy', async (baseline) => {
    const s = await startPlayback(baseline);
    const other = { currentTime: () => 0, duration: () => 1000, getVolume: () => 100, getPlaybackRate: () => 1 };
    for (let i = 0; i < 10; i++) s.manager.start(i % 2 ? s.player : other);
    const onPlayers = Events.count(s.player) + Events.count(other);
    s.page.invokes.length = 0;
    Events.trigger(s.player, 'volumechange');
    const callsPerVolumeChange = s.page.count('player_notify_volume_change');
    s.plugin.destroy();
    return {
        onPlayers, callsPerVolumeChange,
        afterDestroy: Events.count(s.player) + Events.count(other) + Events.count(s.manager),
        settingsHandlers: s.page.window.jmpInfo.settingsUpdate.length,
        timers: s.page.clock.active
    };
},
{ onPlayers: 88, callsPerVolumeChange: 6, afterDestroy: 93, settingsHandlers: 1, timers: 0 },
{ onPlayers: 7, callsPerVolumeChange: 1, afterDestroy: 0, settingsHandlers: 0, timers: 0 });

test('destroy disconnects the native signals', async () => {
    const s = await startPlayback(false);
    let volume = null;
    s.player.setVolume = (v) => { volume = v; };
    s.plugin.destroy();
    s.page.emit('input:volumeChanged', 30);
    assert.equal(volume, null);
});

test('seeks are reported at once, whatever their size or direction', async () => {
    const s = await startPlayback(false);
    s.play(1200); // last report was less than a second ago
    for (const target of [600000, 601500, 601000, 600500, 10000]) {
        s.page.invokes.length = 0;
        s.jumpTo(target);
        assert.deepEqual(s.positions().map((i) => i.args.positionMs), [target]);
    }
    assert.equal(s.page.count('player_notify_seek'), 1);
    assert.equal(s.page.count('player_notify_rate_change'), 1);
});

test('seeking while paused is reported at once', async () => {
    const s = await startPlayback(false);
    s.page.emit('player:paused');
    s.page.invokes.length = 0;
    s.jumpTo(60300);
    assert.deepEqual(s.positions().map((i) => i.args.positionMs), [60300]);
});

test('pause and resume report state, then position, at once', async () => {
    const s = await startPlayback(false);
    s.play(400);
    for (const [signal, state] of [['player:paused', 'Paused'], ['player:playing', 'Playing']]) {
        s.page.invokes.length = 0;
        s.page.emit(signal);
        const cmds = s.page.invokes.map((i) => i.cmd);
        assert.equal(s.page.invokes[0].args.state, state);
        assert.ok(cmds.indexOf('player_notify_position') > 0);
        assert.equal(s.positions()[0].args.positionMs, 60400);
    }
});

test('rate changes are reported at once and fast playback is not taken for seeking', async () => {
    const s = await startPlayback(false);
    s.player.setPlaybackRate(4);
    s.page.emit('player:playbackRateChanged', 4);
    assert.ok(s.page.invokes.some((i) => i.cmd === 'player_notify_rate_change' && i.args.rate === 4));
    s.page.invokes.length = 0;
    s.play(10000, 4);
    assert.equal(s.page.count('player_notify_seek'), 0);
    assert.equal(s.positions().length, 10);
});

test('a stall keeps correcting the extrapolated position', async () => {
    const s = await startPlayback(false);
    s.page.clock.advance(10000); // no timeupdate at all
    assert.equal(s.positions().length, 10);
    assert.ok(s.positions().every((i) => i.args.positionMs === 60000));
});

test('seeking from the Windows media controls reaches the player', async () => {
    const s = await startPlayback(false);
    s.page.emit('input:positionSeek', 1800000);
    const seek = s.page.invokes.find((i) => i.cmd === 'player_seek_to');
    assert.equal(Math.round(seek.args.ms), 1800000);
    assert.equal(s.positions()[0].args.positionMs, 1800000);
});

// ---- nativeshell

const shell = async (baseline, options) => {
    const page = createPage({ baseline, scripts: ['api.js', 'nativeshell.js'], ...options });
    await page.window.initCompleted;
    return page;
};

compare('cursor IPC for 100 unrelated class changes and one idle cycle', async (baseline) => {
    const page = await shell(baseline);
    for (let i = 0; i < 50; i++) {
        page.mutateBody((c) => c.add('x'));
        page.mutateBody((c) => c.remove('x'));
    }
    page.mutateBody((c) => c.add('mouseIdle'));
    page.mutateBody((c) => c.remove('mouseIdle'));
    const sent = page.invokes.filter((i) => i.cmd === 'window_set_cursor_visibility').map((i) => i.args.visible);
    assert.deepEqual(sent.slice(-2), [false, true]);
    return sent.length;
}, 102, 3);

compare('session storage writes per setting change', async (baseline) => {
    const page = await shell(baseline);
    page.window.jmpInfo.settings.main.enableMPV = false;
    page.emit('settings:sectionValueUpdate', 'main', { enableMPV: false });
    const stored = JSON.parse(page.window.sessionStorage.getItem('settings'));
    assert.equal(stored.main.enableMPV, false);
    return page.writes.length;
}, 2, 1);

compare('settings modal opened and closed 10 times', async (baseline) => {
    const page = await shell(baseline);
    const { jmpInfo, NativeShell } = page.window;
    const handlers = () => jmpInfo.settingsUpdate.length + jmpInfo.settingsDescriptionsUpdate.length;
    const base = handlers();
    for (let i = 0; i < 10; i++) {
        NativeShell.openClientSettings();
        await flush();
        assert.equal(page.body.children.length, 1);
        if (i % 2) {
            [...page.body.walk()].find((e) => e.textContent === 'Close').fire('click');
        } else {
            page.body.children[0].fire('click'); // click beside the dialog
        }
        assert.equal(page.body.children.length, 0);
    }
    return { handlers: handlers() - base, styles: page.head.children.length };
}, { handlers: 20, styles: 10 }, { handlers: 0, styles: 0 });

// ---- rejected commands

compare('unhandled rejections when commands fail', async (baseline) => {
    let unhandled = 0;
    const onUnhandled = () => unhandled++;
    // The test runner has its own listener that would fail the test.
    const others = process.listeners('unhandledRejection');
    process.removeAllListeners('unhandledRejection');
    process.on('unhandledRejection', onUnhandled);
    try {
        const page = createPage({
            baseline, scripts: ['api.js', 'hostKeys.js'], failing: ['player_pause', 'window_toggle_fullscreen']
        });
        page.window.api.player.pause();
        page.windowTarget.fire('keydown', { key: 'F11' });
        await new Promise((r) => setTimeout(r, 20));
    } finally {
        process.removeAllListeners('unhandledRejection');
        others.forEach((fn) => process.on('unhandledRejection', fn));
    }
    return unhandled;
}, 2, 0);

test('a caller that awaits a failing command still gets the rejection', async () => {
    const page = createPage({ scripts: ['api.js'], failing: ['player_pause'] });
    await assert.rejects(page.window.api.player.pause(), /no player_pause/);
});
