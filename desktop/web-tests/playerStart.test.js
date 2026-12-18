'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage, createVideoPlayer, playOptions, Events, flush } = require('./harness.js');

async function loadedAudioTrack(options) {
    const page = createPage({ scripts: ['api.js', 'mpvVideoPlayer.js'] });
    await createVideoPlayer(page).player.play({ ...playOptions, ...options });
    return page.invokes.find((i) => i.cmd === 'player_load').args.audioStream;
}

test('a transcode plays its only audio track', async () => {
    const mediaSource = {
        DefaultAudioStreamIndex: 2,
        MediaStreams: [{ Type: 'Video', Index: 0 }, { Type: 'Audio', Index: 1 }, { Type: 'Audio', Index: 2 }]
    };
    assert.equal(await loadedAudioTrack({ mediaSource, playMethod: 'DirectPlay' }), 2);
    assert.equal(await loadedAudioTrack({ mediaSource, playMethod: 'Transcode' }), 1);
});

function createAudioPlayer() {
    const page = createPage({ scripts: ['api.js', 'mpvAudioPlayer.js'] });
    const saved = { volume: 0.5 };
    const player = new page.window._mpvAudioPlayer({
        events: Events, appHost: {}, toast() {},
        appSettings: { get: (k) => saved[k], set(k, v) { saved[k] = v; } }
    });
    return { page, player, saved };
}

test('a song started while the last one fades out reports its position', async () => {
    const { page, player } = createAudioPlayer();
    await player.play(playOptions);
    page.emit('player:playing');
    player.stop(true);
    page.clock.advance(200);
    // what jellyfin-web does to the active player before the next item
    await player.stop(false);
    await player.play(playOptions);
    page.emit('player:playing');
    page.emit('player:positionUpdate', 5000);
    assert.equal(player.currentTime(), 5000);
    // the fade does not go on either
    page.clock.advance(5000);
    await flush();
    assert.equal(player.currentTime(), 5000);
    assert.equal(player.getVolume(), 50);
});

test('turning the volume down to zero does not save full volume', () => {
    const { player, saved } = createAudioPlayer();
    player.setVolume(0);
    assert.equal(saved.volume, 0.5);
});

function stalls({ playMethod = 'DirectPlay', auto = true } = {}) {
    const page = createPage({
        scripts: ['api.js', 'mpvVideoPlayer.js'],
        globals: { jfdQuality: { isAuto: () => auto, hold() {} } }
    });
    const steps = [];
    const playbackManager = { setMaxStreamingBitrate: (o, p) => steps.push([o, p]) };
    const { player } = createVideoPlayer(page, { playbackManager });
    const start = async () => {
        await player.play({ ...playOptions, playMethod });
        page.emit('player:playing');
    };
    const stall = (ms = 1000) => {
        page.emit('player:buffering', 0);
        page.clock.advance(ms);
        page.emit('player:playing');
    };
    return { page, player, steps, start, stall };
}

test('an original that stalls twice in a minute is swapped for a lighter version once', async () => {
    const s = stalls();
    await s.start();
    s.stall();
    s.page.clock.advance(20000);
    assert.equal(s.steps.length, 0);
    s.stall();
    s.stall();
    assert.equal(s.steps.length, 1);
    assert.equal(s.steps[0][0].enableAutomaticBitrateDetection, true);
    assert.equal(s.steps[0][1], s.player);
});

test('one long stall also steps down, short ones far apart do not', async () => {
    const s = stalls();
    await s.start();
    s.stall(6000);
    assert.equal(s.steps.length, 1);
    const t = stalls();
    await t.start();
    for (let i = 0; i < 4; i++) { t.stall(); t.page.clock.advance(61000); }
    assert.equal(t.steps.length, 0);
});

test('stalls after seeking, in conversions or with a chosen quality change nothing', async () => {
    const seek = stalls();
    await seek.start();
    for (let i = 0; i < 3; i++) { seek.player.currentTime(1000 * i); seek.stall(500); }
    const cases = [seek, stalls({ playMethod: 'Transcode' }), stalls({ auto: false })];
    for (const s of cases.slice(1)) { await s.start(); s.stall(); s.stall(6000); }
    assert.deepEqual(cases.map((s) => s.steps.length), [0, 0, 0]);
});
