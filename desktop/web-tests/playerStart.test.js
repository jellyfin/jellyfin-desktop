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
