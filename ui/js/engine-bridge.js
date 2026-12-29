(function () {
    'use strict';
    if (window.top !== window.self) return;
    if (window.__arvEngineInitialized) return;
    window.__arvEngineInitialized = true;

    // Prevent WebView2 hidden-window throttling / visibility pauses on YouTube Music
    try {
        Object.defineProperty(document, 'visibilityState', {
            configurable: true,
            get: function () { return 'visible'; }
        });
        Object.defineProperty(document, 'hidden', {
            configurable: true,
            get: function () { return false; }
        });
    } catch (_) {}

    // --- Built-in YouTube Music Ad-Blocker (Trusted-Types safe, zero eval/innerHTML) ---
    var nativeFetch = window.fetch ? window.fetch.bind(window) : null;
    var nativeJsonParse = JSON.parse;
    var AD_KEYS = ['adPlacements', 'playerAds', 'adSlots', 'adBreakHeartbeatParams', 'adBreakParams'];

    function pruneAdKeys(obj) {
        if (!obj || typeof obj !== 'object') return obj;
        if (Array.isArray(obj)) {
            for (var i = 0; i < obj.length; i++) {
                var item = obj[i];
                if (item && typeof item === 'object') {
                    if (item.playerResponse && typeof item.playerResponse === 'object') {
                        pruneAdKeys(item.playerResponse);
                    }
                    for (var k = 0; k < AD_KEYS.length; k++) {
                        if (AD_KEYS[k] in item) {
                            try { delete item[AD_KEYS[k]]; } catch (_) {}
                        }
                    }
                }
            }
            return obj;
        }
        for (var j = 0; j < AD_KEYS.length; j++) {
            if (AD_KEYS[j] in obj) {
                try { delete obj[AD_KEYS[j]]; } catch (_) {}
            }
        }
        if (obj.playerResponse && typeof obj.playerResponse === 'object') {
            pruneAdKeys(obj.playerResponse);
        }
        return obj;
    }

    try {
        var initialPlayerResp;
        Object.defineProperty(window, 'ytInitialPlayerResponse', {
            configurable: true,
            get: function () { return initialPlayerResp; },
            set: function (v) { initialPlayerResp = pruneAdKeys(v); }
        });
    } catch (_) {}

    try {
        JSON.parse = function (text, reviver) {
            var parsed = nativeJsonParse.call(JSON, text, reviver);
            if (parsed && typeof parsed === 'object') {
                pruneAdKeys(parsed);
            }
            return parsed;
        };
    } catch (_) {}

    try {
        if (window.Response && Response.prototype && Response.prototype.json) {
            var origRespJson = Response.prototype.json;
            Response.prototype.json = function () {
                return origRespJson.apply(this, arguments).then(function (data) {
                    return pruneAdKeys(data);
                });
            };
        }
    } catch (_) {}

    try {
        if (nativeFetch) {
            window.fetch = function (input, init) {
                var url = '';
                try {
                    url = typeof input === 'string' ? input : (input && input.url) || '';
                } catch (_) {}
                var apiBase = typeof window.__ARV_API_BASE === 'string' ? window.__ARV_API_BASE : '';
                var isOwnHeartbeat = apiBase && url.indexOf(apiBase) === 0;
                if (!isOwnHeartbeat && url && (
                    url.indexOf('/pagead/') !== -1 ||
                    url.indexOf('/api/stats/ads') !== -1 ||
                    url.indexOf('/ptracking') !== -1 ||
                    url.indexOf('doubleclick.net') !== -1 ||
                    url.indexOf('googlesyndication.com') !== -1 ||
                    url.indexOf('googleadservices.com') !== -1
                )) {
                    return Promise.resolve(new Response('{}', {
                        status: 200,
                        headers: { 'Content-Type': 'application/json' }
                    }));
                }
                return nativeFetch(input, init);
            };
        }
    } catch (_) {}

    var NAV_SEQ_KEY = '__arv_nav_seq';
    var FALLBACK_YT_SEQ_KEY = '__arv_fallback_yt_seq';

    var activeSeq = 0;
    var activeLoadSeq = 0;
    var appliedSeekSeq = 0;
    var endedSentSeq = 0;
    var errorSentSeq = 0;
    var loadStartedAt = 0;
    var hasPlayed = false;
    var latestCmd = null;
    var heartbeatInFlight = false;
    var hookedVideo = null;
    var navigating = false;

    function getApiBase() {
        return typeof window.__ARV_API_BASE === 'string' ? window.__ARV_API_BASE : '';
    }

    function getVideoEl() {
        return document.querySelector('video.html5-main-video') || document.querySelector('video');
    }

    function getMoviePlayer() {
        return document.getElementById('movie_player');
    }

    function getLoadedVideoId(mp) {
        try {
            if (mp && typeof mp.getVideoData === 'function') {
                var vd = mp.getVideoData();
                if (vd && vd.video_id) return String(vd.video_id);
            }
        } catch (_) {}
        try {
            var u = new URL(window.location.href);
            if (u.pathname === '/watch') {
                return u.searchParams.get('v') || '';
            }
        } catch (_) {}
        return '';
    }

    function getMpState(mp) {
        try {
            if (mp && typeof mp.getPlayerState === 'function') {
                return Number(mp.getPlayerState());
            }
        } catch (_) {}
        return -1;
    }

    function isAdPlaying(mp) {
        if (!mp || !mp.classList) return false;
        return mp.classList.contains('ad-showing') || mp.classList.contains('ad-interrupting');
    }

    function clickSkipAdIfReady() {
        try {
            var btns = document.querySelectorAll(
                '.ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern, button[class*="skip-ad"]'
            );
            for (var i = 0; i < btns.length; i++) {
                var b = btns[i];
                if (b && b.offsetParent !== null && typeof b.click === 'function') {
                    b.click();
                    break;
                }
            }
        } catch (_) {}
    }

    function dismissNonBlockingPrompts() {
        try {
            var selectors = [
                'ytmusic-you-there-renderer button',
                'yt-confirm-dialog-renderer #confirm-button button',
                'tp-yt-paper-dialog yt-button-renderer.dismiss-button button'
            ];
            for (var i = 0; i < selectors.length; i++) {
                var btn = document.querySelector(selectors[i]);
                if (btn && btn.offsetParent !== null && typeof btn.click === 'function') {
                    btn.click();
                }
            }
        } catch (_) {}
    }

    function checkYtErrorText() {
        try {
            var errNode = document.querySelector('.ytp-error-content-wrap-reason, .ytp-error-content-wrap');
            if (errNode && errNode.offsetParent !== null) {
                var txt = (errNode.textContent || '').trim();
                if (txt) return txt;
            }
        } catch (_) {}
        return '';
    }

    function ensureVideoHooks(video) {
        if (!video || video === hookedVideo) return;
        hookedVideo = video;
        video.addEventListener('ended', function () {
            if (!latestCmd || !latestCmd.video_id) return;
            var mp = getMoviePlayer();
            if (isAdPlaying(mp)) return;
            if (hasPlayed && latestCmd.track_seq !== endedSentSeq) {
                endedSentSeq = latestCmd.track_seq;
                try { video.pause(); } catch (_) {}
                sendHeartbeat('ended');
            }
        });
        video.addEventListener('playing', function () { sendHeartbeat('tick'); });
        video.addEventListener('pause', function () { sendHeartbeat('tick'); });
        video.addEventListener('loadedmetadata', function () { sendHeartbeat('tick'); });
    }

    function navigateToTrack(cmd, targetHost) {
        if (navigating) return;
        navigating = true;
        try {
            sessionStorage.setItem(NAV_SEQ_KEY, String(cmd.track_seq));
        } catch (_) {}
        window.location.href = 'https://' + targetHost + '/watch?v=' + encodeURIComponent(cmd.video_id);
    }

    function reconcile(cmd) {
        if (!cmd || navigating) return;
        latestCmd = cmd;

        var mp = getMoviePlayer();
        var video = getVideoEl();
        if (video) ensureVideoHooks(video);

        var adActive = isAdPlaying(mp);
        if (adActive) {
            loadStartedAt = Date.now();
            try {
                if (mp && typeof mp.mute === 'function') mp.mute();
                if (video) {
                    video.muted = true;
                    if (Number.isFinite(video.duration) && video.duration > 0 && video.currentTime < video.duration - 0.15) {
                        video.playbackRate = 16;
                        video.currentTime = video.duration;
                    }
                    if (cmd.is_playing && video.paused) {
                        var ap = video.play();
                        if (ap && typeof ap.catch === 'function') ap.catch(function () {});
                    }
                }
            } catch (_) {}
            clickSkipAdIfReady();
            return;
        }

        if (video && video.playbackRate !== 1) {
            try { video.playbackRate = 1; } catch (_) {}
        }

        if (!cmd.video_id) {
            activeSeq = cmd.track_seq;
            activeLoadSeq = 0;
            loadStartedAt = 0;
            hasPlayed = false;
            try {
                if (mp && typeof mp.stopVideo === 'function') mp.stopVideo();
                if (video) {
                    video.pause();
                    video.muted = true;
                }
            } catch (_) {}
            return;
        }

        var currentHost = window.location.hostname;
        var loadedVid = getLoadedVideoId(mp);
        var fallbackSeq = '';
        try { fallbackSeq = sessionStorage.getItem(FALLBACK_YT_SEQ_KEY) || ''; } catch (_) {}
        var preferredHost = (fallbackSeq === String(cmd.track_seq)) ? 'www.youtube.com' : 'music.youtube.com';

        // On initial launch at https://music.youtube.com/ (not /watch), jump immediately to /watch?v=...
        if (window.location.pathname !== '/watch') {
            activeSeq = cmd.track_seq;
            navigateToTrack(cmd, preferredHost);
            return;
        }

        // Detect host/track mismatch or new track request
        var isNewTrackCmd = (cmd.track_seq !== activeSeq);
        if (isNewTrackCmd) {
            activeSeq = cmd.track_seq;
            hasPlayed = false;
            loadStartedAt = Date.now();
            activeLoadSeq = 0;
            appliedSeekSeq = cmd.seek_seq || 0;

            if (currentHost !== preferredHost || window.location.pathname !== '/watch') {
                navigateToTrack(cmd, preferredHost);
                return;
            }
            if (loadedVid === cmd.video_id && video && Number(video.currentTime || 0) > 1.5) {
                try {
                    if (mp && typeof mp.seekTo === 'function') mp.seekTo(0, true);
                    else video.currentTime = 0;
                } catch (_) {}
            }
        }

        var urlVid = '';
        try {
            if (window.location.pathname === '/watch') {
                urlVid = new URL(window.location.href).searchParams.get('v') || '';
            }
        } catch (_) {}

        // If on the desired host & /watch page, load via SPA player when possible else navigate
        if (loadedVid !== cmd.video_id) {
            if (hasPlayed && loadedVid && loadedVid !== cmd.video_id && cmd.track_seq !== endedSentSeq) {
                // YouTube auto-advanced internally to next track — stop it and advance ArvMusic queue
                endedSentSeq = cmd.track_seq;
                try {
                    if (video) video.pause();
                    if (mp && typeof mp.pauseVideo === 'function') mp.pauseVideo();
                } catch (_) {}
                sendHeartbeat('ended');
                return;
            }

            if (currentHost !== preferredHost || window.location.pathname !== '/watch') {
                navigateToTrack(cmd, preferredHost);
                return;
            }

            if (mp && typeof mp.loadVideoById === 'function' && activeLoadSeq !== cmd.track_seq) {
                activeLoadSeq = cmd.track_seq;
                loadStartedAt = Date.now();
                try {
                    mp.loadVideoById({ videoId: cmd.video_id, startSeconds: 0 });
                } catch (_) {
                    navigateToTrack(cmd, preferredHost);
                }
                return;
            }

            if (activeLoadSeq === cmd.track_seq && !hasPlayed && Date.now() - loadStartedAt > 2500) {
                navigateToTrack(cmd, preferredHost);
                return;
            }

            if (urlVid !== cmd.video_id && (Date.now() - loadStartedAt > 1800)) {
                navigateToTrack(cmd, preferredHost);
                return;
            }
        } else {
            activeLoadSeq = cmd.track_seq;
            if (!loadStartedAt) loadStartedAt = Date.now();
        }

        // Watchdog for unavailable/non-music videos before playback starts
        if (!hasPlayed) {
            var ytErr = checkYtErrorText();
            var timedOut = document.readyState === 'complete'
                && loadStartedAt > 0
                && (Date.now() - loadStartedAt > 15000)
                && (!video || (Number(video.currentTime || 0) < 0.1 && video.readyState < 2));

            if ((ytErr || timedOut) && cmd.track_seq !== errorSentSeq) {
                if (currentHost === 'music.youtube.com' && fallbackSeq !== String(cmd.track_seq)) {
                    try { sessionStorage.setItem(FALLBACK_YT_SEQ_KEY, String(cmd.track_seq)); } catch (_) {}
                    navigateToTrack(cmd, 'www.youtube.com');
                    return;
                }
                errorSentSeq = cmd.track_seq;
                sendHeartbeat('error', ytErr || 'Timeout memuat audio YouTube Music.');
                return;
            }
        }

        if (!video) return;

        var curTime = Number(video.currentTime || 0);
        var dur = Number(video.duration || 0);
        if (!Number.isFinite(dur) || dur < 0) dur = 0;

        if (loadedVid === cmd.video_id && (curTime > 0.35 || (!video.paused && video.readyState >= 3))) {
            hasPlayed = true;
        }

        // Check natural end reliably
        var mpState = getMpState(mp);
        var nearEnd = hasPlayed && dur > 8 && curTime >= dur - 0.55 && video.paused;
        if (hasPlayed && (video.ended || mpState === 0 || nearEnd)) {
            if (cmd.track_seq !== endedSentSeq) {
                endedSentSeq = cmd.track_seq;
                try { video.pause(); } catch (_) {}
                sendHeartbeat('ended');
            }
            return;
        }

        // Apply seek command
        if (cmd.seek_seq && cmd.seek_seq !== appliedSeekSeq) {
            appliedSeekSeq = cmd.seek_seq;
            var targetSec = Math.max(0, Number(cmd.seek_sec || 0));
            try {
                if (mp && typeof mp.seekTo === 'function') mp.seekTo(targetSec, true);
                else video.currentTime = targetSec;
            } catch (_) {}
        }

        // Apply volume & mute
        var vol = Math.max(0, Math.min(1, Number(cmd.volume != null ? cmd.volume : 0.85)));
        var muted = !!cmd.muted;
        try {
            if (mp && typeof mp.setVolume === 'function') {
                mp.setVolume(Math.round(vol * 100));
            }
            if (mp) {
                if (muted && typeof mp.mute === 'function') mp.mute();
                else if (!muted && typeof mp.unMute === 'function') mp.unMute();
            }
            if (Math.abs(video.volume - vol) > 0.01) video.volume = vol;
            if (video.muted !== muted) video.muted = muted;
        } catch (_) {}

        // Enforce play / pause state
        try {
            if (cmd.is_playing) {
                if (video.paused && mpState !== 1) {
                    if (mp && typeof mp.playVideo === 'function') mp.playVideo();
                    var p = video.play();
                    if (p && typeof p.catch === 'function') p.catch(function () {});
                }
            } else {
                if (!video.paused) {
                    if (mp && typeof mp.pauseVideo === 'function') mp.pauseVideo();
                    video.pause();
                }
            }
        } catch (_) {}
    }

    function sendHeartbeat(eventName, errorReason) {
        var apiBase = getApiBase();
        if (!apiBase || !nativeFetch || navigating) return;
        if (heartbeatInFlight && eventName === 'tick') return;

        heartbeatInFlight = true;
        var mp = getMoviePlayer();
        var video = getVideoEl();
        var adActive = isAdPlaying(mp);
        var mpState = getMpState(mp);
        var curTime = video ? Number(video.currentTime || 0) : 0;
        var dur = video ? Number(video.duration || 0) : 0;
        if (!Number.isFinite(curTime) || curTime < 0) curTime = 0;
        if (!Number.isFinite(dur) || dur < 0) dur = 0;

        var report = {
            event: eventName || 'tick',
            track_seq: latestCmd ? latestCmd.track_seq : 0,
            loaded_video_id: getLoadedVideoId(mp),
            is_playing: !!(video && !video.paused && !video.ended),
            is_buffering: !!(mpState === 3 || (video && !video.paused && video.readyState < 3)),
            is_ad: adActive,
            current_time: adActive ? 0 : curTime,
            duration: adActive ? 0 : dur,
            host: window.location.hostname || '',
            error: errorReason || null
        };

        nativeFetch(apiBase + '/api/engine_heartbeat', {
            method: 'POST',
            mode: 'cors',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(report)
        })
            .then(function (res) {
                if (!res.ok) throw new Error('HTTP ' + res.status);
                return res.json();
            })
            .then(function (cmd) {
                reconcile(cmd);
            })
            .catch(function (err) {
                window.__arvLastErr = String(err);
            })
            .finally(function () {
                heartbeatInFlight = false;
            });
    }

    window.__arvEngine = {
        pull: function () {
            sendHeartbeat('pull');
        }
    };

    var dismissCounter = 0;
    setInterval(function () {
        sendHeartbeat('tick');
        dismissCounter++;
        if (dismissCounter % 6 === 0) {
            dismissNonBlockingPrompts();
        }
    }, 350);

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', function () {
            sendHeartbeat('pull');
        });
    } else {
        setTimeout(function () { sendHeartbeat('pull'); }, 50);
    }
})();
