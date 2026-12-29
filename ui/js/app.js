(function () {
    'use strict';

    var currentQueueId = null;
    var currentVideoId = null;
    var currentTrackMeta = null;
    var lastPlayerState = {};
    var engineState = {};
    var liveElapsedSec = 0;
    var liveDurationSec = 0;
    var liveIsPlaying = false;
    var lastProgressAnchorMs = Date.now();
    var isAdvancing = false;
    var isSeekingUi = false;
    var settingsPopulated = false;
    var mutedState = false;
    var masterVol = 0.85;
    var shuffleState = false;
    var repeatState = 'off';
    var searchType = 'song';
    var exploreLoaded = false;
    var lastQueueSig = '';
    var lastBannedSig = '';
    var queueEpoch = 0;
    var modalPlaylist = null;

    var el = {
        navBtns: document.querySelectorAll('.side-nav-btn'),
        queueCountBadge: document.getElementById('queueCountBadge'),
        sideRadioStatus: document.getElementById('sideRadioStatus'),
        sideRadioSeed: document.getElementById('sideRadioSeed'),
        playerErrorHint: document.getElementById('playerErrorHint'),
        searchSection: document.getElementById('searchSection'),
        exploreSection: document.getElementById('exploreSection'),
        queueSection: document.getElementById('queueSection'),
        recapSection: document.getElementById('recapSection'),
        settingsSection: document.getElementById('settingsSection'),
        searchForm: document.getElementById('searchForm'),
        searchInput: document.getElementById('searchInput'),
        searchSubmitBtn: document.getElementById('searchSubmitBtn'),
        searchTypeChips: document.getElementById('searchTypeChips'),
        searchResults: document.getElementById('searchResults'),
        refreshExploreBtn: document.getElementById('refreshExploreBtn'),
        exploreContainer: document.getElementById('exploreContainer'),
        clearRequestsBtn: document.getElementById('clearRequestsBtn'),
        clearAllBtn: document.getElementById('clearAllBtn'),
        requestCountText: document.getElementById('requestCountText'),
        requestList: document.getElementById('requestList'),
        autoradioStatusLabel: document.getElementById('autoradioStatusLabel'),
        refreshRadioBtn: document.getElementById('refreshRadioBtn'),
        radioSeedSummary: document.getElementById('radioSeedSummary'),
        useCurrentSeedBtn: document.getElementById('useCurrentSeedBtn'),
        unlockSeedBtn: document.getElementById('unlockSeedBtn'),
        autoradioList: document.getElementById('autoradioList'),
        historyList: document.getElementById('historyList'),
        desktopRecapContainer: document.getElementById('desktopRecapContainer'),
        autoradioEnabledSelect: document.getElementById('autoradioEnabledSelect'),
        autoradioModeSelect: document.getElementById('autoradioModeSelect'),
        lockedModeOpt: document.getElementById('lockedModeOpt'),
        radioBufferInput: document.getElementById('radioBufferInput'),
        dedupeLimitInput: document.getElementById('dedupeLimitInput'),
        maxPlaylistInput: document.getElementById('maxPlaylistInput'),
        saveSettingsBtn: document.getElementById('saveSettingsBtn'),
        banForm: document.getElementById('banForm'),
        banUrlInput: document.getElementById('banUrlInput'),
        banReasonInput: document.getElementById('banReasonInput'),
        banSubmitBtn: document.getElementById('banSubmitBtn'),
        bannedCountText: document.getElementById('bannedCountText'),
        bannedSongsList: document.getElementById('bannedSongsList'),
        nowThumb: document.getElementById('nowThumb'),
        nowTitle: document.getElementById('nowTitle'),
        nowSourceBadge: document.getElementById('nowSourceBadge'),
        engineStatusBadge: document.getElementById('engineStatusBadge'),
        nowArtist: document.getElementById('nowArtist'),
        nowElapsed: document.getElementById('nowElapsed'),
        nowDuration: document.getElementById('nowDuration'),
        seekInput: document.getElementById('seekInput'),
        shuffleBtn: document.getElementById('shuffleBtn'),
        prevBtn: document.getElementById('prevBtn'),
        playPauseBtn: document.getElementById('playPauseBtn'),
        nextBtn: document.getElementById('nextBtn'),
        repeatBtn: document.getElementById('repeatBtn'),
        lyricsBtn: document.getElementById('lyricsBtn'),
        banCurrentBtn: document.getElementById('banCurrentBtn'),
        muteBtn: document.getElementById('muteBtn'),
        volumeInput: document.getElementById('volumeInput'),
        playlistDialog: document.getElementById('playlistDialog'),
        plModalTitle: document.getElementById('plModalTitle'),
        plModalMeta: document.getElementById('plModalMeta'),
        plSelectAllBtn: document.getElementById('plSelectAllBtn'),
        plEnqueueSelectedBtn: document.getElementById('plEnqueueSelectedBtn'),
        plModalList: document.getElementById('plModalList'),
        toast: document.getElementById('toast')
    };

    var toastTimer = null;
    function showToast(msg, isError) {
        el.toast.textContent = msg;
        el.toast.className = 'toast show' + (isError ? ' error' : '');
        clearTimeout(toastTimer);
        toastTimer = setTimeout(function () { el.toast.classList.remove('show'); }, 2600);
    }

    function esc(str) {
        return String(str || '').replace(/[&<>"']/g, function (c) {
            return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
        });
    }

    function fmtSec(sec) {
        var s = Math.max(0, Math.floor(Number(sec) || 0));
        var m = Math.floor(s / 60);
        var r = s % 60;
        return m + ':' + (r < 10 ? '0' : '') + r;
    }

    function thumbTag(url, videoId, cls) {
        var fb = videoId ? ('https://i.ytimg.com/vi/' + encodeURIComponent(videoId) + '/hqdefault.jpg') : '';
        return '<img class="' + esc(cls) + '" referrerpolicy="no-referrer" loading="lazy" src="' + esc(url || fb) + '" data-fb="' + esc(fb) + '" onerror="if(this.dataset.fb&&this.src!==this.dataset.fb){this.src=this.dataset.fb;}else{this.onerror=null;}" alt="">';
    }

    async function apiJson(url, options) {
        var controller = typeof AbortController === 'function' ? new AbortController() : null;
        var timer = controller ? setTimeout(function () { controller.abort(); }, 15000) : null;
        var opts = Object.assign({}, options || {});
        if (controller && !opts.signal) opts.signal = controller.signal;
        try {
            var res = await fetch(url, opts);
            var data = await res.json();
            if (!res.ok || !data.ok) throw new Error(data.error || ('HTTP ' + res.status));
            return data;
        } catch (err) {
            if (err && err.name === 'AbortError') {
                throw new Error('Permintaan timeout (15 detik). Cek koneksi internet atau coba lagi.');
            }
            throw err;
        } finally {
            if (timer) clearTimeout(timer);
        }
    }

    function postJson(url, payload) {
        return apiJson(url, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(payload || {})
        });
    }

    var lyricsOverlay = typeof window.getLyricsOverlay === 'function' ? window.getLyricsOverlay() : null;
    function getInterpolatedElapsed() {
        var base = Number(liveElapsedSec || 0);
        if (liveIsPlaying && !engineState.is_buffering && !engineState.is_ad) {
            base += Math.max(0, (Date.now() - lastProgressAnchorMs) / 1000);
        }
        if (liveDurationSec > 0) base = Math.min(liveDurationSec, base);
        return Math.max(0, base);
    }

    function getLyricsPlaybackState() {
        return {
            track: currentTrackMeta,
            elapsedSec: getInterpolatedElapsed(),
            isPlaying: liveIsPlaying,
            canControl: true,
            canSeek: true
        };
    }

    function openLyrics() {
        if (!lyricsOverlay || !currentTrackMeta) return;
        lyricsOverlay.open(getLyricsPlaybackState(), {
            onTogglePlay: function () { togglePlay(); },
            onSeek: function (sec) { seekTo(sec); },
            onSkip: function () { advanceNext(false); }
        });
    }
    el.lyricsBtn.addEventListener('click', openLyrics);

    var recapView = typeof window.createRecapView === 'function'
        ? window.createRecapView(el.desktopRecapContainer, {
            onEnqueue: async function (track, btnEl) {
                if (btnEl) btnEl.disabled = true;
                try {
                    var data = await postJson('/api/enqueue_track', Object.assign({}, track, { play_now: false }));
                    applySnapshot(data.queue, data.engine);
                    showToast('Ditambahkan ke antrean: ' + (track.title || 'Lagu'));
                    recapView.refresh();
                } catch (err) {
                    if (btnEl) btnEl.disabled = false;
                    showToast(err.message, true);
                }
            }
        }) : null;

    // Navigation
    function switchTab(tab) {
        el.navBtns.forEach(function (b) { b.classList.toggle('active', b.dataset.tab === tab); });
        el.searchSection.style.display = tab === 'search' ? '' : 'none';
        el.exploreSection.style.display = tab === 'explore' ? '' : 'none';
        el.queueSection.style.display = tab === 'queue' ? '' : 'none';
        el.recapSection.style.display = tab === 'recap' ? '' : 'none';
        el.settingsSection.style.display = tab === 'settings' ? '' : 'none';
        if (tab === 'explore' && !exploreLoaded) loadExplore();
        if (tab === 'recap' && recapView) recapView.load();
    }
    el.navBtns.forEach(function (btn) {
        btn.addEventListener('click', function () { switchTab(btn.dataset.tab); });
    });

    // Native <dialog closedby="any"> fallback for WebViews without closedBy
    if (el.playlistDialog && !('closedBy' in HTMLDialogElement.prototype)) {
        var pressedOutside = false;
        el.playlistDialog.addEventListener('pointerdown', function (e) {
            var r = el.playlistDialog.getBoundingClientRect();
            pressedOutside = e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
        });
        el.playlistDialog.addEventListener('pointerup', function (e) {
            var r = el.playlistDialog.getBoundingClientRect();
            var out = e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
            if (pressedOutside && out) el.playlistDialog.close();
        });
    }

    // Audio Engine UI Sync & MediaSession
    function applyPlayerVolume() {
        el.muteBtn.textContent = mutedState ? '🔇' : '🔊';
        el.muteBtn.classList.toggle('btn-danger', mutedState);
        el.volumeInput.value = String(Math.round(masterVol * 100));
    }

    var mediaSessionBound = false;
    function updateMediaSession(track) {
        if (!('mediaSession' in navigator) || !track) return;
        try {
            var thumb = track.thumbnail_url || ('https://i.ytimg.com/vi/' + encodeURIComponent(track.video_id) + '/hqdefault.jpg');
            navigator.mediaSession.metadata = new MediaMetadata({
                title: track.title || 'ArvMusic',
                artist: track.artist || 'YouTube Music',
                artwork: thumb ? [{ src: thumb, sizes: '512x512', type: 'image/jpeg' }] : []
            });
            if (!mediaSessionBound) {
                mediaSessionBound = true;
                navigator.mediaSession.setActionHandler('play', function () { togglePlay(true); });
                navigator.mediaSession.setActionHandler('pause', function () { togglePlay(false); });
                navigator.mediaSession.setActionHandler('nexttrack', function () { advanceNext(false); });
                navigator.mediaSession.setActionHandler('previoustrack', function () { el.prevBtn.click(); });
            }
        } catch (_) {}
    }

    function applyEngineState(eng, ps, cur) {
        engineState = eng || engineState || {};
        if (!cur) {
            liveElapsedSec = 0;
            liveDurationSec = 0;
            liveIsPlaying = false;
            lastProgressAnchorMs = Date.now();
            el.engineStatusBadge.style.display = 'none';
            el.playPauseBtn.textContent = '▶ Play';
            return;
        }

        var loadedMatch = engineState.loaded_video_id === cur.video_id;
        liveIsPlaying = loadedMatch && !engineState.is_ad ? !!engineState.is_playing : !!(ps && ps.is_playing);
        if (loadedMatch && !engineState.is_ad && Number(engineState.current_time || 0) >= 0) {
            liveElapsedSec = Number(engineState.current_time || 0);
        } else if (ps && Number(ps.playback_time || 0) > 0) {
            liveElapsedSec = Number(ps.playback_time || 0);
        } else {
            liveElapsedSec = 0;
        }

        var engDur = loadedMatch && !engineState.is_ad ? Number(engineState.duration || 0) : 0;
        liveDurationSec = engDur > 0 ? engDur : Number(cur.duration_sec || 0);
        lastProgressAnchorMs = Date.now();

        el.playPauseBtn.textContent = (ps && ps.is_playing) ? '⏸ Pause' : '▶ Play';

        if (engineState.is_ad) {
            el.engineStatusBadge.textContent = 'Melewati iklan...';
            el.engineStatusBadge.style.display = '';
        } else if (ps && ps.is_playing && (!loadedMatch || !engineState.connected)) {
            el.engineStatusBadge.textContent = 'Memuat audio...';
            el.engineStatusBadge.style.display = '';
        } else if (ps && ps.is_playing && engineState.is_buffering) {
            el.engineStatusBadge.textContent = 'Buffering...';
            el.engineStatusBadge.style.display = '';
        } else {
            el.engineStatusBadge.style.display = 'none';
        }
    }

    async function advanceNext(fromNaturalEnd) {
        if (isAdvancing) return;
        isAdvancing = true;
        try {
            var data = await postJson('/api/player_next', {
                expected_queue_id: currentQueueId,
                from_natural_end: !!fromNaturalEnd
            });
            applySnapshot(data.queue, data.engine);
        } catch (err) {
            showToast(err.message, true);
        } finally {
            isAdvancing = false;
        }
    }

    async function togglePlay(forceState) {
        var nextPlaying = typeof forceState === 'boolean' ? forceState : !(lastPlayerState && lastPlayerState.is_playing);
        try {
            var data = await postJson('/api/player_toggle', { is_playing: nextPlaying });
            applySnapshot(data.queue, data.engine);
        } catch (_) {}
    }

    async function seekTo(sec) {
        liveElapsedSec = Math.max(0, Number(sec || 0));
        lastProgressAnchorMs = Date.now();
        try {
            var data = await postJson('/api/player_seek', { playback_time: liveElapsedSec });
            applySnapshot(data.queue, data.engine);
        } catch (_) {}
    }

    function applySnapshot(snapshot, eng) {
        if (!snapshot) return;
        var ps = snapshot.player_state || {};
        var cur = snapshot.current || null;
        var requests = snapshot.requests || [];
        var autoradio = snapshot.autoradio || [];
        var history = snapshot.history || [];

        el.queueCountBadge.textContent = String(requests.length + autoradio.length);
        el.requestCountText.textContent = requests.length + ' lagu';

        shuffleState = !!ps.shuffle_mode;
        repeatState = ps.repeat_mode || 'off';
        el.shuffleBtn.textContent = '🔀 ' + (shuffleState ? 'On' : 'Off');
        el.shuffleBtn.classList.toggle('is-active', shuffleState);
        el.repeatBtn.textContent = '🔁 ' + (repeatState === 'one' ? 'One' : (repeatState === 'all' ? 'All' : 'Off'));
        el.repeatBtn.classList.toggle('is-active', repeatState !== 'off');

        var arEnabled = !!ps.autoradio_enabled;
        el.autoradioStatusLabel.textContent = arEnabled ? 'Aktif' : 'Nonaktif';
        el.sideRadioStatus.textContent = arEnabled ? 'Aktif' : 'Off';

        var seedInfo = snapshot.autoradio_seed || {};
        if (!arEnabled) {
            el.radioSeedSummary.textContent = 'Auto-Radio nonaktif';
            el.sideRadioSeed.textContent = 'Auto-Radio nonaktif';
        } else if (seedInfo.title) {
            var txt = (seedInfo.locked ? '🔒 ' : '🎵 ') + seedInfo.title + (seedInfo.artist ? (' — ' + seedInfo.artist) : '');
            el.radioSeedSummary.textContent = txt;
            el.sideRadioSeed.textContent = txt;
        } else {
            el.radioSeedSummary.textContent = 'Mengikuti lagu terakhir...';
            el.sideRadioSeed.textContent = 'Menunggu lagu...';
        }
        el.unlockSeedBtn.style.display = (ps.autoradio_mode === 'locked' && ps.autoradio_seed_video_id) ? '' : 'none';
        el.useCurrentSeedBtn.disabled = !cur;
        lastPlayerState = ps;

        if (!cur) {
            currentQueueId = null;
            currentVideoId = null;
            currentTrackMeta = null;
            el.nowTitle.textContent = 'Belum ada lagu diputar';
            el.nowArtist.textContent = 'Cari lagu atau pilih dari Explore untuk mulai memutar';
            el.nowSourceBadge.className = 'badge';
            el.nowSourceBadge.textContent = 'Standby';
            el.lyricsBtn.disabled = true;
            el.banCurrentBtn.disabled = true;
            el.playPauseBtn.textContent = '▶ Play';
            el.playerErrorHint.style.display = 'none';
            el.nowElapsed.textContent = '0:00';
            el.nowDuration.textContent = '0:00';
            el.seekInput.value = '0';
            applyEngineState(eng, ps, null);
        } else {
            var trackChanged = Number(cur.id) !== Number(currentQueueId) || String(cur.video_id) !== String(currentVideoId);
            currentTrackMeta = cur;
            el.nowTitle.textContent = cur.title;
            el.nowArtist.textContent = cur.artist || 'YouTube Music';
            el.nowThumb.src = cur.thumbnail_url || ('https://i.ytimg.com/vi/' + encodeURIComponent(cur.video_id) + '/hqdefault.jpg');
            el.lyricsBtn.disabled = false;
            el.banCurrentBtn.disabled = false;

            if (cur.source_type === 'autoradio') {
                el.nowSourceBadge.className = 'badge badge-radio';
                el.nowSourceBadge.textContent = 'Auto-Radio';
            } else if (cur.source_type === 'playlist') {
                el.nowSourceBadge.className = 'badge badge-playlist';
                el.nowSourceBadge.textContent = 'Playlist';
            } else {
                el.nowSourceBadge.className = 'badge badge-request';
                el.nowSourceBadge.textContent = 'Antrean';
            }

            if (ps.last_error) {
                el.playerErrorHint.textContent = ps.last_error;
                el.playerErrorHint.style.display = '';
            } else {
                el.playerErrorHint.style.display = 'none';
            }

            currentQueueId = cur.id;
            currentVideoId = cur.video_id;
            applyEngineState(eng, ps, cur);
            if (trackChanged) updateMediaSession(cur);
        }

        if (lyricsOverlay && lyricsOverlay.isOpen()) {
            lyricsOverlay.sync(getLyricsPlaybackState());
        }

        renderQueueLists(requests, autoradio, history);
    }

    function renderQueueLists(requests, autoradio, history) {
        var sig = JSON.stringify({
            e: queueEpoch,
            r: requests.map(function (x) { return [x.id, x.video_id, x.priority_order]; }),
            a: autoradio.map(function (x) { return [x.id, x.video_id]; }),
            h: history.map(function (x) { return [x.id, x.status, x.is_banned]; })
        });
        if (sig === lastQueueSig || (queueDragCtl && queueDragCtl.isDragging())) return;
        lastQueueSig = sig;

        if (requests.length === 0) {
            el.requestList.innerHTML = '<div class="empty-box">Antrean utama kosong. Auto-Radio akan memutar lagu secara otomatis.</div>';
        } else {
            el.requestList.innerHTML = requests.map(function (it, idx) {
                return '<div class="track-row" data-id="' + it.id + '" data-draggable="1">' +
                    '<button class="drag-handle" type="button" title="Seret atau tekan Panah Atas/Bawah untuk urutkan" aria-label="Geser urutan ' + esc(it.title) + '">⋮⋮</button>' +
                    '<span class="queue-rank">' + (idx + 1) + '</span>' +
                    thumbTag(it.thumbnail_url, it.video_id, 'track-thumb') +
                    '<div class="track-info">' +
                        '<div class="track-title">' + esc(it.title) + '</div>' +
                        '<div class="track-sub">' + esc(it.artist || 'YouTube Music') + (it.duration_text ? ' • ' + esc(it.duration_text) : '') + '</div>' +
                    '</div>' +
                    '<div class="track-actions">' +
                        '<button class="btn btn-primary btn-sm" type="button" data-q-play="' + it.id + '">▶ Putar</button>' +
                        '<button class="btn btn-sm" type="button" data-q-next="' + it.id + '" title="Jadikan Berikutnya">⬆ Next</button>' +
                        '<button class="btn btn-ban btn-sm" type="button" data-q-ban="' + it.id + '" title="Ban lagu">🚫</button>' +
                        '<button class="btn btn-danger btn-sm" type="button" data-q-del="' + it.id + '" title="Hapus">✕</button>' +
                    '</div>' +
                '</div>';
            }).join('');
        }

        if (autoradio.length === 0) {
            el.autoradioList.innerHTML = '<div class="empty-box">Belum ada antrean Auto-Radio. Putar 1 lagu untuk menghasilkan rekomendasi.</div>';
        } else {
            el.autoradioList.innerHTML = autoradio.map(function (it, idx) {
                return '<div class="track-row">' +
                    '<span class="queue-rank">' + (idx + 1) + '</span>' +
                    thumbTag(it.thumbnail_url, it.video_id, 'track-thumb') +
                    '<div class="track-info">' +
                        '<div class="track-title">' + esc(it.title) + '</div>' +
                        '<div class="track-sub">' + esc(it.artist || 'YouTube Music') + (it.duration_text ? ' • ' + esc(it.duration_text) : '') + '</div>' +
                    '</div>' +
                    '<span class="badge badge-radio">Radio</span>' +
                    '<div class="track-actions">' +
                        '<button class="btn btn-primary btn-sm" type="button" data-q-play="' + it.id + '">▶ Putar</button>' +
                        '<button class="btn btn-ban btn-sm" type="button" data-q-ban="' + it.id + '">🚫</button>' +
                    '</div>' +
                '</div>';
            }).join('');
        }

        if (history.length === 0) {
            el.historyList.innerHTML = '<div class="empty-box">Belum ada riwayat pemutaran.</div>';
        } else {
            el.historyList.innerHTML = history.map(function (it) {
                var p = esc(JSON.stringify({ videoId: it.video_id, title: it.title, artist: it.artist, durationText: it.duration_text, durationSec: it.duration_sec, thumbnail: it.thumbnail_url }));
                return '<div class="track-row">' +
                    thumbTag(it.thumbnail_url, it.video_id, 'track-thumb') +
                    '<div class="track-info">' +
                        '<div class="track-title">' + esc(it.title) + '</div>' +
                        '<div class="track-sub">' + esc(it.artist || 'YouTube Music') + ' • ' + esc(it.status) + '</div>' +
                    '</div>' +
                    '<div class="track-actions">' +
                        (it.is_banned ? '<span class="badge badge-banned">🚫 Di-Ban</span>' : '<button class="btn btn-sm" type="button" data-enqueue=\'' + p + '\'>+ Antre</button>') +
                    '</div>' +
                '</div>';
            }).join('');
        }
    }

    var queueDragCtl = typeof window.attachQueueDragReorder === 'function'
        ? window.attachQueueDragReorder(el.requestList, {
            onReorder: async function (orderedIds) {
                queueEpoch++;
                try {
                    var data = await postJson('/api/queue_reorder', { ordered_ids: orderedIds });
                    applySnapshot(data.queue);
                    showToast('Urutan antrean diperbarui');
                } catch (err) {
                    queueEpoch++;
                    lastQueueSig = '';
                    fetchState();
                    showToast(err.message, true);
                }
            }
        }) : null;

    function renderBannedSongs(list) {
        var arr = list || [];
        var sig = JSON.stringify(arr.map(function (b) { return [b.id, b.video_id, b.reason]; }));
        if (sig === lastBannedSig) return;
        lastBannedSig = sig;
        el.bannedCountText.textContent = String(arr.length);
        if (arr.length === 0) {
            el.bannedSongsList.innerHTML = '<div class="empty-box">Belum ada lagu yang di-ban.</div>';
            return;
        }
        el.bannedSongsList.innerHTML = arr.map(function (b) {
            return '<div class="track-row">' +
                thumbTag(b.thumbnail_url, b.video_id, 'track-thumb') +
                '<div class="track-info">' +
                    '<div class="track-title">' + esc(b.title) + '</div>' +
                    '<div class="track-sub">' + esc(b.artist || b.video_id) + (b.reason ? ' • ' + esc(b.reason) : '') + '</div>' +
                '</div>' +
                '<button class="btn btn-sm btn-green" type="button" data-unban="' + b.id + '">Unban</button>' +
            '</div>';
        }).join('');
    }

    function applySettings(s, ps) {
        if (!s) return;
        masterVol = Number(s.master_volume != null ? s.master_volume : 0.85);
        mutedState = !!s.muted;
        applyPlayerVolume();
        if (!settingsPopulated) {
            el.radioBufferInput.value = String(s.autoradio_buffer_size || 3);
            el.dedupeLimitInput.value = String(s.history_dedupe_limit || 40);
            el.maxPlaylistInput.value = String(s.max_playlist_import || 50);
            if (ps) {
                el.autoradioEnabledSelect.value = ps.autoradio_enabled ? '1' : '0';
                el.autoradioModeSelect.value = ps.autoradio_mode || 'same_vibe';
                el.lockedModeOpt.style.display = ps.autoradio_mode === 'locked' ? '' : 'none';
            }
            settingsPopulated = true;
        }
    }

    async function fetchState() {
        try {
            var data = await apiJson('/api/state');
            applySettings(data.settings, data.queue && data.queue.player_state);
            applySnapshot(data.queue, data.engine);
            renderBannedSongs(data.banned_songs);
        } catch (_) {}
    }

    // Track rendering in Search & Explore
    function trackRowHtml(it) {
        if (it.playlistId && !it.videoId) {
            return '<div class="track-row">' +
                thumbTag(it.thumbnail, '', 'track-thumb') +
                '<div class="track-info">' +
                    '<div class="track-title">' + esc(it.title) + '</div>' +
                    '<div class="track-sub">' + esc(it.artist || 'Playlist YouTube Music') + '</div>' +
                '</div>' +
                '<span class="badge badge-playlist">Playlist</span>' +
                '<button class="btn btn-blue btn-sm" type="button" data-open-pl="' + esc(it.playlistId) + '">Buka</button>' +
            '</div>';
        }
        var p = esc(JSON.stringify(it));
        var actions = '';
        if (it.queue_status === 'banned') {
            actions = '<span class="badge badge-banned">🚫 Di-Ban</span>';
        } else if (it.queue_status === 'playing') {
            actions = '<span class="badge badge-request">Diputar</span>';
        } else {
            actions = '<button class="btn btn-primary btn-sm" type="button" data-play-now=\'' + p + '\'>▶ Putar</button>' +
                (it.queue_status === 'pending'
                    ? '<span class="badge badge-playlist">Di Antrean</span>'
                    : '<button class="btn btn-sm" type="button" data-enqueue=\'' + p + '\'>+ Antre</button>');
        }
        var lyricSnippet = it.lyricMatched && it.lyricSnippet
            ? '<div class="track-lyric-snippet"><span class="badge badge-lyric-match">🎤 Cocok Lirik</span><span class="track-lyric-quote">"' + esc(it.lyricSnippet) + '"</span></div>'
            : '';

        return '<div class="track-row">' +
            thumbTag(it.thumbnail, it.videoId, 'track-thumb') +
            '<div class="track-info">' +
                '<div class="track-title">' + esc(it.title) + '</div>' +
                '<div class="track-sub">' + esc(it.artist || 'YouTube Music') + (it.durationText ? ' • ' + esc(it.durationText) : '') + '</div>' +
                lyricSnippet +
            '</div>' +
            '<div class="track-actions">' + actions + '</div>' +
        '</div>';
    }

    async function runSearch() {
        var q = (el.searchInput.value || '').trim();
        if (!q) return;
        el.searchSubmitBtn.disabled = true;
        el.searchResults.innerHTML = '<div class="empty-box">Mencari di YouTube Music...</div>';
        try {
            var data = await apiJson('/api/search?q=' + encodeURIComponent(q) + '&type=' + encodeURIComponent(searchType));
            if (data.mode === 'url_playlist' && data.playlist) {
                openPlaylistDialog(data.playlist);
                el.searchResults.innerHTML = '<div class="empty-box">Playlist "' + esc(data.playlist.title) + '" dibuka pada dialog preview.</div>';
            } else if (data.mode === 'url_video' && data.track) {
                el.searchResults.innerHTML = trackRowHtml(data.track);
            } else {
                var items = data.items || [];
                el.searchResults.innerHTML = items.length === 0
                    ? '<div class="empty-box">Tidak ditemukan hasil untuk "' + esc(q) + '".</div>'
                    : items.map(trackRowHtml).join('');
            }
        } catch (err) {
            el.searchResults.innerHTML = '<div class="empty-box" style="color:#fecaca;">' + esc(err.message) + '</div>';
        } finally {
            el.searchSubmitBtn.disabled = false;
        }
    }

    el.searchForm.addEventListener('submit', function (e) { e.preventDefault(); runSearch(); });
    el.searchTypeChips.addEventListener('click', function (e) {
        var chip = e.target.closest('.chip');
        if (!chip) return;
        searchType = chip.dataset.type || 'song';
        el.searchTypeChips.querySelectorAll('.chip').forEach(function (c) { c.classList.toggle('active', c === chip); });
        if ((el.searchInput.value || '').trim()) runSearch();
    });

    async function loadExplore() {
        el.exploreContainer.innerHTML = '<div class="empty-box">Memuat katalog Explore YouTube Music...</div>';
        try {
            var data = await apiJson('/api/explore');
            exploreLoaded = true;
            var secs = data.sections || [];
            if (secs.length === 0) {
                el.exploreContainer.innerHTML = '<div class="empty-box">Katalog Explore sedang kosong.</div>';
                return;
            }
            el.exploreContainer.innerHTML = secs.map(function (sec) {
                var cards = (sec.items || []).map(function (it) {
                    var btnHtml = it.playlistId && !it.videoId
                        ? '<button class="btn btn-blue btn-sm" type="button" data-open-pl="' + esc(it.playlistId) + '">Buka Playlist</button>'
                        : '<div style="display:flex;gap:6px;"><button class="btn btn-primary btn-sm" style="flex:1;" type="button" data-play-now=\'' + esc(JSON.stringify(it)) + '\'>▶ Putar</button><button class="btn btn-sm" type="button" data-enqueue=\'' + esc(JSON.stringify(it)) + '\'>+</button></div>';
                    return '<div class="explore-card">' +
                        thumbTag(it.thumbnail, it.videoId, '') +
                        '<div class="explore-card-title">' + esc(it.title) + '</div>' +
                        '<div class="explore-card-sub">' + esc(it.artist || 'YouTube Music') + '</div>' +
                        btnHtml +
                    '</div>';
                }).join('');
                return '<div style="margin-bottom:20px;"><h3 style="margin:0 0 10px;font-size:1rem;">' + esc(sec.title) + '</h3><div class="explore-grid">' + cards + '</div></div>';
            }).join('');
        } catch (err) {
            el.exploreContainer.innerHTML = '<div class="empty-box" style="color:#fecaca;">' + esc(err.message) + '</div>';
        }
    }
    el.refreshExploreBtn.addEventListener('click', loadExplore);

    function openPlaylistDialog(pl) {
        modalPlaylist = pl;
        el.plModalTitle.textContent = pl.title || 'Preview Playlist';
        el.plModalMeta.textContent = (pl.author ? pl.author + ' • ' : '') + (pl.items || []).length + ' lagu';
        el.plModalList.innerHTML = (pl.items || []).map(function (it) {
            return '<label class="track-row" style="cursor:pointer;">' +
                '<input type="checkbox" class="pl-track-chk" value="' + esc(it.videoId) + '" checked style="width:18px;height:18px;flex-shrink:0;">' +
                thumbTag(it.thumbnail, it.videoId, 'track-thumb') +
                '<div class="track-info">' +
                    '<div class="track-title">' + esc(it.title) + '</div>' +
                    '<div class="track-sub">' + esc(it.artist || 'YouTube Music') + (it.durationText ? ' • ' + esc(it.durationText) : '') + '</div>' +
                '</div>' +
            '</label>';
        }).join('');
        if (typeof el.playlistDialog.showModal === 'function') el.playlistDialog.showModal();
    }

    el.plSelectAllBtn.addEventListener('click', function () {
        var chks = el.plModalList.querySelectorAll('.pl-track-chk');
        var allChecked = Array.prototype.every.call(chks, function (c) { return c.checked; });
        chks.forEach(function (c) { c.checked = !allChecked; });
    });

    el.plEnqueueSelectedBtn.addEventListener('click', async function () {
        if (!modalPlaylist) return;
        var ids = [];
        el.plModalList.querySelectorAll('.pl-track-chk:checked').forEach(function (c) { ids.push(c.value); });
        if (ids.length === 0) { showToast('Pilih minimal 1 lagu.', true); return; }
        el.plEnqueueSelectedBtn.disabled = true;
        try {
            var data = await postJson('/api/enqueue_playlist', {
                playlist_id: modalPlaylist.playlistId,
                video_ids: ids
            });
            applySnapshot(data.queue, data.engine);
            el.playlistDialog.close();
            showToast(data.added_count + ' lagu ditambahkan dari playlist!');
        } catch (err) {
            showToast(err.message, true);
        } finally {
            el.plEnqueueSelectedBtn.disabled = false;
        }
    });

    // Global delegated clicks for track actions
    document.addEventListener('click', async function (e) {
        var playNowBtn = e.target.closest('[data-play-now]');
        if (playNowBtn) {
            playNowBtn.disabled = true;
            try {
                var tr = JSON.parse(playNowBtn.dataset.playNow);
                var data = await postJson('/api/enqueue_track', Object.assign({}, tr, { play_now: true }));
                applySnapshot(data.queue, data.engine);
                showToast('Memutar: ' + tr.title);
            } catch (err) {
                showToast(err.message, true);
            } finally {
                playNowBtn.disabled = false;
            }
            return;
        }

        var enqBtn = e.target.closest('[data-enqueue]');
        if (enqBtn) {
            enqBtn.disabled = true;
            try {
                var tr2 = JSON.parse(enqBtn.dataset.enqueue);
                var data2 = await postJson('/api/enqueue_track', Object.assign({}, tr2, { play_now: false }));
                applySnapshot(data2.queue, data2.engine);
                showToast('Ditambahkan ke antrean: ' + tr2.title);
            } catch (err) {
                showToast(err.message, true);
            } finally {
                enqBtn.disabled = false;
            }
            return;
        }

        var plBtn = e.target.closest('[data-open-pl]');
        if (plBtn) {
            try {
                var pl = await apiJson('/api/inspect_playlist?id=' + encodeURIComponent(plBtn.dataset.openPl));
                openPlaylistDialog(pl);
            } catch (err) { showToast(err.message, true); }
            return;
        }

        var qPlay = e.target.closest('[data-q-play]');
        if (qPlay) {
            try {
                var d1 = await postJson('/api/queue_play_now', { id: Number(qPlay.dataset.qPlay) });
                applySnapshot(d1.queue, d1.engine);
            } catch (err) { showToast(err.message, true); }
            return;
        }

        var qNext = e.target.closest('[data-q-next]');
        if (qNext) {
            try {
                var d2 = await postJson('/api/queue_move_next', { id: Number(qNext.dataset.qNext) });
                applySnapshot(d2.queue, d2.engine);
                showToast('Lagu dinaikkan ke antrean berikutnya');
            } catch (err) { showToast(err.message, true); }
            return;
        }

        var qBan = e.target.closest('[data-q-ban]');
        if (qBan) {
            try {
                var d3 = await postJson('/api/ban_song', { queue_id: Number(qBan.dataset.qBan) });
                applySnapshot(d3.queue, d3.engine);
                renderBannedSongs(d3.banned_songs);
                showToast('Lagu di-ban dari daftar putar');
            } catch (err) { showToast(err.message, true); }
            return;
        }

        var qDel = e.target.closest('[data-q-del]');
        if (qDel) {
            try {
                var d4 = await postJson('/api/queue_remove', { id: Number(qDel.dataset.qDel) });
                applySnapshot(d4.queue, d4.engine);
            } catch (err) { showToast(err.message, true); }
            return;
        }

        var unban = e.target.closest('[data-unban]');
        if (unban) {
            try {
                var d5 = await postJson('/api/unban_song', { id: Number(unban.dataset.unban) });
                applySnapshot(d5.queue);
                renderBannedSongs(d5.banned_songs);
                showToast('Lagu dihapus dari daftar ban');
            } catch (err) { showToast(err.message, true); }
        }
    });

    // Player controls
    el.playPauseBtn.addEventListener('click', function () { togglePlay(); });
    el.nextBtn.addEventListener('click', function () { advanceNext(false); });
    el.prevBtn.addEventListener('click', async function () {
        try {
            var data = await postJson('/api/player_prev', {});
            applySnapshot(data.queue, data.engine);
        } catch (err) { showToast(err.message, true); }
    });
    el.shuffleBtn.addEventListener('click', async function () {
        var data = await postJson('/api/save_settings', { shuffle_mode: !shuffleState });
        applySnapshot(data.queue, data.engine);
    });
    el.repeatBtn.addEventListener('click', async function () {
        var next = repeatState === 'off' ? 'all' : (repeatState === 'all' ? 'one' : 'off');
        var data = await postJson('/api/save_settings', { repeat_mode: next });
        applySnapshot(data.queue, data.engine);
    });
    el.muteBtn.addEventListener('click', async function () {
        mutedState = !mutedState;
        applyPlayerVolume();
        postJson('/api/player_volume', { volume: masterVol, muted: mutedState }).catch(function () {});
        await postJson('/api/save_settings', { muted: mutedState });
    });
    el.volumeInput.addEventListener('input', function () {
        masterVol = Number(el.volumeInput.value) / 100;
        if (masterVol > 0 && mutedState) mutedState = false;
        applyPlayerVolume();
        postJson('/api/player_volume', { volume: masterVol, muted: mutedState }).catch(function () {});
    });
    el.volumeInput.addEventListener('change', function () {
        postJson('/api/save_settings', { master_volume: masterVol, muted: mutedState }).catch(function () {});
    });

    el.seekInput.addEventListener('input', function () { isSeekingUi = true; });
    el.seekInput.addEventListener('change', function () {
        isSeekingUi = false;
        var dur = Number(liveDurationSec || (currentTrackMeta && currentTrackMeta.duration_sec) || 0);
        if (dur > 0) seekTo((Number(el.seekInput.value) / 100) * dur);
    });

    el.banCurrentBtn.addEventListener('click', async function () {
        if (!currentQueueId) return;
        try {
            var data = await postJson('/api/ban_song', { queue_id: currentQueueId });
            applySnapshot(data.queue, data.engine);
            renderBannedSongs(data.banned_songs);
            showToast('Lagu di-ban dan dilewati');
        } catch (err) { showToast(err.message, true); }
    });

    el.clearRequestsBtn.addEventListener('click', async function () {
        var data = await postJson('/api/queue_clear', { scope: 'requests' });
        applySnapshot(data.queue, data.engine);
        showToast('Antrean utama dikosongkan');
    });
    el.clearAllBtn.addEventListener('click', async function () {
        var data = await postJson('/api/queue_clear', { scope: 'all' });
        applySnapshot(data.queue, data.engine);
        showToast('Semua antrean direset');
    });
    el.refreshRadioBtn.addEventListener('click', async function () {
        var data = await postJson('/api/radio_refresh', {});
        applySnapshot(data.queue);
        showToast('Auto-Radio diperbarui (' + data.added + ' lagu)');
    });
    el.useCurrentSeedBtn.addEventListener('click', async function () {
        if (!currentTrackMeta) return;
        var data = await postJson('/api/save_settings', {
            autoradio_mode: 'locked',
            autoradio_seed_video_id: currentTrackMeta.video_id,
            autoradio_seed_label: currentTrackMeta.title
        });
        settingsPopulated = false;
        applySettings(null, data.queue && data.queue.player_state);
        applySnapshot(data.queue);
        showToast('Feel Auto-Radio dikunci ke lagu aktif');
    });
    el.unlockSeedBtn.addEventListener('click', async function () {
        var data = await postJson('/api/save_settings', {
            autoradio_mode: 'same_vibe',
            autoradio_seed_video_id: ''
        });
        settingsPopulated = false;
        applySettings(null, data.queue && data.queue.player_state);
        applySnapshot(data.queue);
        showToast('Auto-Radio kembali mengikuti lagu terakhir');
    });

    el.saveSettingsBtn.addEventListener('click', async function () {
        try {
            var data = await postJson('/api/save_settings', {
                autoradio_enabled: el.autoradioEnabledSelect.value === '1',
                autoradio_mode: el.autoradioModeSelect.value,
                autoradio_buffer_size: Number(el.radioBufferInput.value || 3),
                history_dedupe_limit: Number(el.dedupeLimitInput.value || 40),
                max_playlist_import: Number(el.maxPlaylistInput.value || 50)
            });
            settingsPopulated = false;
            applySettings(data.settings, data.queue && data.queue.player_state);
            applySnapshot(data.queue);
            showToast('Pengaturan disimpan');
        } catch (err) { showToast(err.message, true); }
    });

    el.banForm.addEventListener('submit', async function (e) {
        e.preventDefault();
        var urlVal = (el.banUrlInput.value || '').trim();
        if (!urlVal) return;
        el.banSubmitBtn.disabled = true;
        try {
            var data = await postJson('/api/ban_song', { url: urlVal, reason: el.banReasonInput.value.trim() });
            el.banUrlInput.value = '';
            el.banReasonInput.value = '';
            applySnapshot(data.queue);
            renderBannedSongs(data.banned_songs);
            showToast('Lagu ditambahkan ke daftar ban');
        } catch (err) {
            showToast(err.message, true);
        } finally {
            el.banSubmitBtn.disabled = false;
        }
    });

    // Desktop Keyboard Shortcuts
    document.addEventListener('keydown', function (e) {
        var tag = (document.activeElement && document.activeElement.tagName) || '';
        var inInput = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
        if (lyricsOverlay && lyricsOverlay.isOpen()) return;
        if (el.playlistDialog && el.playlistDialog.open) return;

        if (e.key === 'Escape' || (!inInput && (e.key === 'm' || e.key === 'M'))) {
            el.muteBtn.click();
        } else if (!inInput && e.code === 'Space') {
            e.preventDefault();
            togglePlay();
        } else if (e.ctrlKey && e.key === 'ArrowRight') {
            e.preventDefault();
            advanceNext(false);
        } else if (e.ctrlKey && e.key === 'ArrowLeft') {
            e.preventDefault();
            el.prevBtn.click();
        }
    });

    // Smooth UI progress ticker (250ms) + Engine/Queue poll (1s)
    setInterval(function () {
        if (!currentQueueId) return;
        var curSec = getInterpolatedElapsed();
        var durSec = Number(liveDurationSec || (currentTrackMeta && currentTrackMeta.duration_sec) || 0);
        el.nowElapsed.textContent = fmtSec(curSec);
        el.nowDuration.textContent = fmtSec(durSec);
        if (!isSeekingUi && durSec > 0) {
            el.seekInput.value = String(Math.min(100, Math.round((curSec / durSec) * 100)));
        }
        if (lyricsOverlay && lyricsOverlay.isOpen()) {
            lyricsOverlay.tickTime(curSec);
        }
    }, 250);

    setInterval(function () {
        fetchState();
    }, 1000);

    fetchState();
})();
