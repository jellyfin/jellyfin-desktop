(function() {
const remap = {
    "play_pause": "playpause",
    "seek_forward": "fastforward",
    "seek_backward": "rewind",
    "host:fullscreen": "togglefullscreen",
    "cycle_audio": "changeaudiotrack",
    "cycle_subtitles": "changesubtitletrack",
    "increase_volume": "volumeup",
    "decrease_volume": "volumedown",
    "step_backward": "previouschapter",
    "step_forward": "nextchapter",
    "enter": "select",
}

// Windows extrapolates the position between reports, so one per second is
// enough while playing normally. Slightly under 1000 so that timer jitter
// doesn't push a report to the next tick.
const POSITION_REPORT_MS = 950;
// How far (ms) playback may run ahead of the clock before it counts as a jump.
const JUMP_TOLERANCE_MS = 500;

class inputPlugin {
    constructor({ inputManager, playbackManager }) {
        this.name = 'Input Plugin';
        this.type = 'input';
        this.id = 'inputPlugin';

        this.progressInterval = null;
        this.attachedPlayer = null;
        this.destroyed = false;
        // Undo functions for everything registered on the current player, and
        // for everything registered for the lifetime of the plugin. Events.off
        // only removes the exact function it is given, so each one is kept.
        this.playerCleanups = [];
        this.cleanups = [];

        const connect = (signal, handler) => {
            signal.connect(handler);
            this.cleanups.push(() => signal.disconnect(handler));
        };
        const listen = (cleanups, target, name, handler) => {
            window.Events.on(target, name, handler);
            cleanups.push(() => window.Events.off(target, name, handler));
        };

        (async () => {
            const api = await window.apiPromise;
            if (this.destroyed) return;

            connect(api.input.hostInput, (actions) => {
                actions.forEach(action => {
                    if (action === 'shuffle') {
                        playbackManager.setQueueShuffleMode('Shuffle');
                    } else if (action === 'sorted') {
                        playbackManager.setQueueShuffleMode('Sorted');
                    } else if (action === 'previous') {
                        const currentPlayer = playbackManager._currentPlayer;
                        if (currentPlayer && playbackManager.isPlayingAudio(currentPlayer)) {
                            const currentTime = playbackManager.currentTime(currentPlayer);
                            const currentIndex = playbackManager.getCurrentPlaylistIndex(currentPlayer);

                            if (currentTime >= 5 * 1000 || currentIndex <= 0) {
                                playbackManager.seekPercent(0, currentPlayer);
                            } else {
                                playbackManager.previousTrack(currentPlayer);
                            }
                        } else if (currentPlayer) {
                            playbackManager.previousTrack(currentPlayer);
                        }
                    } else {
                        if (remap.hasOwnProperty(action)) {
                            action = remap[action];
                        }
                        inputManager.handleCommand(action, {});
                    }
                });
            });

            const updateQueueState = function() {
                try {
                    if (!api || !api.player) {
                        return;
                    }

                    const playlist = playbackManager._playQueueManager?.getPlaylist();
                    if (!playlist || !Array.isArray(playlist)) {
                        return;
                    }

                    const currentIndex = playbackManager._playQueueManager?.getCurrentPlaylistIndex();
                    if (currentIndex === undefined || currentIndex === null || currentIndex < 0) {
                        return;
                    }

                    const canNext = currentIndex < playlist.length - 1;

                    const state = playbackManager.getPlayerState();
                    const isMusic = state?.NowPlayingItem?.MediaType === 'Audio';
                    const canPrevious = isMusic ? true : currentIndex > 0;

                    api.player.notifyQueueChange(canNext, canPrevious);
                } catch (e) {
                    console.error('PlayerMedia: Error in updateQueueState:', e);
                }
            };

            // Progress reporting. Positions are in milliseconds.
            let paused = false;
            let lastDuration = 0;
            let lastPosition = 0; // last position seen, reported or not
            let lastSeenAt = 0;   // when lastPosition last changed
            let lastReportedAt = 0;

            const seePosition = (positionMs) => {
                if (positionMs === lastPosition) return;
                lastPosition = positionMs;
                lastSeenAt = performance.now();
            };

            const reportPosition = (positionMs) => {
                seePosition(positionMs);
                lastReportedAt = performance.now();
                api.player.notifyPosition(Math.floor(positionMs));
            };

            const reportCurrentPosition = () => {
                const positionMs = playbackManager.currentTime();
                if (positionMs !== undefined && positionMs !== null) {
                    reportPosition(positionMs);
                }
            };

            const checkDuration = () => {
                const duration = playbackManager.duration();
                if (duration && duration !== lastDuration) {
                    lastDuration = duration;
                    api.player.notifyDurationChange(Math.floor(duration / 10000));
                }
            };

            // Reports jumps at once and steady progress about once a second.
            const checkPosition = (player) => {
                const positionMs = playbackManager.currentTime();
                if (positionMs === undefined || positionMs === null) return;

                const now = performance.now();
                const moved = positionMs - lastPosition;
                if (lastPosition > 0 && Math.abs(moved) > 2000) {
                    // Player-initiated seek - set rate to 0 during buffering
                    api.player.notifyRateChange(0.0);
                    api.player.notifySeek(Math.floor(positionMs));
                    // notifySeek alone doesn't move the Windows media controls
                    reportPosition(positionMs);
                    return;
                }

                const rate = Number(player.getPlaybackRate?.()) || 1;
                const jumped = moved < -100
                    || moved > (now - lastSeenAt) * rate + JUMP_TOLERANCE_MS
                    || (paused && moved > 100);
                if (jumped || (!paused && now - lastReportedAt >= POSITION_REPORT_MS)) {
                    reportPosition(positionMs);
                } else {
                    seePosition(positionMs);
                }
            };

            const onSettingsUpdate = (() => {
                let lastFullscreenState = window.jmpInfo.settings.main.fullscreen;
                return (section) => {
                    if (section === 'main') {
                        const currentFullscreenState = window.jmpInfo.settings.main.fullscreen;
                        if (currentFullscreenState !== lastFullscreenState) {
                            lastFullscreenState = currentFullscreenState;
                            const currentPlayer = playbackManager._currentPlayer;
                            if (currentPlayer) {
                                window.Events.trigger(currentPlayer, 'fullscreenchange');
                            }
                        }
                    }
                };
            })();
            window.jmpInfo.settingsUpdate.push(onSettingsUpdate);
            this.cleanups.push(() => {
                window.jmpInfo.settingsUpdate = window.jmpInfo.settingsUpdate.filter((fn) => fn !== onSettingsUpdate);
            });

            connect(api.player.playbackRateChanged, (rate) => {
                const currentPlayer = playbackManager._currentPlayer;

                if (currentPlayer && currentPlayer._playRate !== undefined) {
                    currentPlayer._playRate = rate;
                }

                if (window.Events && currentPlayer) {
                    window.Events.trigger(currentPlayer, 'ratechange');
                }
            });

            connect(api.input.volumeChanged, (volume) => {
                const currentPlayer = playbackManager._currentPlayer;
                if (currentPlayer && typeof currentPlayer.setVolume === 'function') {
                    currentPlayer.setVolume(volume);
                }
            });

            connect(api.input.rateChanged, (rate) => {
                const currentPlayer = playbackManager._currentPlayer;
                if (currentPlayer && typeof currentPlayer.setPlaybackRate === 'function') {
                    currentPlayer.setPlaybackRate(rate);
                }
            });

            // WORKAROUND: MPRIS spec has no "Buffering" playback state
            // During seek buffering, we set Rate to 0.0 to stop MPRIS clients from
            // auto-incrementing position. Once buffering completes, we restore Rate to 1.0.
            connect(api.input.positionSeek, (positionMs) => {
                const currentPlayer = playbackManager._currentPlayer;
                if (currentPlayer) {
                    const duration = playbackManager.duration();
                    if (duration) {
                        const percent = (positionMs * 10000) / duration * 100;
                        playbackManager.seekPercent(percent, currentPlayer);
                    }
                }

                reportPosition(positionMs);
                api.player.notifyRateChange(0.0);
            });

            listen(this.cleanups, playbackManager, 'playlistitemremove', updateQueueState);
            listen(this.cleanups, playbackManager, 'playlistitemadd', updateQueueState);
            listen(this.cleanups, playbackManager, 'playlistitemchange', updateQueueState);

            // playbackManager always emits this, while the player itself gets
            // no 'playbackstop' when another item replaces the current one.
            listen(this.cleanups, playbackManager, 'playbackstop', (e, playbackStopInfo) => {
                this.stopProgress();
                paused = false;
                lastPosition = 0;

                updateQueueState();

                const isNavigating = !!(playbackStopInfo && playbackStopInfo.nextMediaType);
                api.player.notifyPlaybackStop(isNavigating);
            });

            listen(this.cleanups, playbackManager, 'playbackstart', (e, player) => {
                if (!player) return;

                lastDuration = 0;

                const state = playbackManager.getPlayerState();
                if (state && state.NowPlayingItem) {
                    api.player.notifyMetadata(state.NowPlayingItem);

                    reportCurrentPosition();

                    if (typeof player.getVolume === 'function') {
                        api.player.notifyVolumeChange(player.getVolume() / 100.0);
                    }
                }

                if (player === this.attachedPlayer) return;

                this.detachPlayer();
                this.attachedPlayer = player;
                const onPlayer = (name, handler) => listen(this.playerCleanups, player, name, handler);

                onPlayer('shufflequeuemodechange', () => {
                    api.player.notifyShuffleChange(playbackManager.getQueueShuffleMode() === 'Shuffle');
                });

                onPlayer('repeatmodechange', () => {
                    api.player.notifyRepeatChange(playbackManager.getRepeatMode());
                });

                onPlayer('playing', () => {
                    paused = false;
                    api.player.notifyPlaybackState('Playing');

                    updateQueueState();

                    api.player.notifyRateChange(1.0);

                    checkDuration();
                    reportCurrentPosition();
                    lastSeenAt = performance.now();

                    // timeupdate drives the position while playback advances;
                    // the timer also covers stalls, when it stops coming.
                    this.stopProgress();
                    this.progressInterval = setInterval(() => {
                        checkDuration();
                        checkPosition(player);
                    }, 1000);
                });

                onPlayer('pause', () => {
                    paused = true;
                    this.stopProgress();
                    api.player.notifyPlaybackState('Paused');
                    api.player.notifyRateChange(0.0);
                    reportCurrentPosition();
                });

                onPlayer('volumechange', () => {
                    if (typeof player.getVolume === 'function') {
                        api.player.notifyVolumeChange(player.getVolume() / 100.0);
                    }
                });

                onPlayer('ratechange', () => {
                    if (typeof player.getPlaybackRate === 'function') {
                        api.player.notifyRateChange(player.getPlaybackRate());
                    }
                });

                onPlayer('timeupdate', () => checkPosition(player));
            });

            api.system.hello("jmpInputPlugin");
        })();
    }

    stopProgress() {
        clearInterval(this.progressInterval);
        this.progressInterval = null;
    }

    detachPlayer() {
        this.stopProgress();
        this.playerCleanups.splice(0).forEach((undo) => undo());
        this.attachedPlayer = null;
    }

    destroy() {
        this.destroyed = true;
        this.detachPlayer();
        this.cleanups.splice(0).forEach((undo) => undo());

        console.log('SystemMedia: inputPlugin destroyed and cleaned up');
    }
}

window._inputPlugin = inputPlugin;
})();
