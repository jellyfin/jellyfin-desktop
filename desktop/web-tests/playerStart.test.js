'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage, createVideoPlayer, playOptions } = require('./harness.js');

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
