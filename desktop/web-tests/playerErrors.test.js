'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { createPage, playOptions, Events, flush } = require('./harness.js');

const transcodable = { ...playOptions, mediaSource: { MediaStreams: [], SupportsTranscoding: true } };

// A video player that is loading a file, with the parts of jellyfin-web it
// uses. `answer` settles the retry question.
async function startVideo(options = transcodable, { failing } = {}) {
    const page = createPage({ scripts: ['api.js', 'mpvVideoPlayer.js'], failing });
    const state = { loading: false, questions: 0, errors: [], page };
    const player = new page.window._mpvVideoPlayer({
        events: Events,
        loading: { show() { state.loading = true; }, hide() { state.loading = false; } },
        appRouter: { showVideoOsd() {} },
        appHost: {}, globalize: {},
        appSettings: { get: () => 1, set() {} },
        dashboard: { default: { setBackdropTransparency() {} } },
        confirm: () => {
            state.questions++;
            return new Promise((resolve, reject) => { state.answer = (ok) => (ok ? resolve() : reject(new Error('no'))); });
        }
    });
    Events.on(player, 'error', (e, data) => state.errors.push(data));
    state.player = player;
    state.started = player.play({ ...options, fullscreen: true });
    if (!failing) await state.started;
    return state;
}

test('a failed video goes back to the page and asks before transcoding', async () => {
    const s = await startVideo();
    assert.equal(s.loading, true);
    s.page.emit('player:error', 'loading failed');
    await flush();
    assert.equal(s.loading, false);
    assert.equal(s.page.body.children.length, 0);
    assert.equal(s.questions, 1);
    assert.deepEqual(s.errors, []);
    s.answer(true);
    await flush();
    // No streamInfo: jellyfin-web uses that of the player and retries.
    assert.equal(JSON.stringify(s.errors), '[{"type":"MEDIA_DECODE_ERROR"}]');
});

test('declining the retry reports an error that cannot be retried', async () => {
    const s = await startVideo();
    s.page.emit('player:error', 'loading failed');
    await flush();
    s.answer(false);
    await flush();
    assert.equal(s.errors.length, 1);
    assert.equal(s.errors[0].streamInfo.mediaSource.SupportsTranscoding, false);
});

test('a video that cannot be transcoded fails without a question', async () => {
    const s = await startVideo(playOptions);
    s.page.emit('player:error', 'loading failed');
    await flush();
    assert.equal(s.questions, 0);
    assert.equal(s.errors.length, 1);
});

test('answering after another video started does not stop that one', async () => {
    const s = await startVideo();
    s.page.emit('player:error', 'loading failed');
    await flush();
    await s.player.stop(false);
    await s.player.play(transcodable);
    s.answer(true);
    await flush();
    assert.deepEqual(s.errors, []);
});

test('an error that arrives after a stop is ignored', async () => {
    const s = await startVideo();
    await s.player.stop(false);
    const stops = s.page.count('player_stop');
    s.page.emit('player:error', 'loading failed');
    await flush();
    assert.equal(s.questions, 0);
    assert.deepEqual(s.errors, []);
    assert.equal(s.page.count('player_stop'), stops);
});

async function startAudio({ failing } = {}) {
    const page = createPage({ scripts: ['api.js', 'mpvAudioPlayer.js'], failing });
    const toasts = [];
    const errors = [];
    const player = new page.window._mpvAudioPlayer({
        events: Events, appHost: {}, toast: (text) => toasts.push(text),
        appSettings: { values: { volume: 0.5 }, get(k) { return this.values[k]; }, set(k, v) { this.values[k] = v; } }
    });
    Events.on(player, 'error', (e, data) => errors.push(data));
    const started = player.play(playOptions);
    if (!failing) await started;
    return { page, player, toasts, errors, started };
}

test('a failed song shows a toast and reports the error', async () => {
    const s = await startAudio();
    s.page.emit('player:error', 'loading failed');
    assert.deepEqual(s.toasts, ['media error: loading failed']);
    assert.equal(JSON.stringify(s.errors), '[{"type":"MEDIA_DECODE_ERROR"}]');
    assert.deepEqual(s.page.errors.filter((e) => !e.startsWith('media error')), []);
});

test('a load the player refuses rejects play()', async () => {
    const failing = ['player_load'];
    await assert.rejects((await startVideo(transcodable, { failing })).started, /no player_load/);
    await assert.rejects((await startAudio({ failing })).started, /no player_load/);
});
