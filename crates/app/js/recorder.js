// Gigaleads Share recorder: screen + mic capture, camera bubble, and upload-while-recording.
//
// The Leptos UI calls the exported functions and listens for `reel:recorder` window events.
// Each event's `detail` is a JSON snapshot of the recorder state.
//
// Design notes
// - The camera bubble is a Document Picture-in-Picture window (always on top, Chromium only).
//   When you share your entire screen it is captured like any other window, so we never
//   composite video on a canvas (which Chrome throttles in background tabs).
// - MediaRecorder emits a chunk every CHUNK_MS. Each chunk is uploaded right away, so after
//   "stop" only the last couple of seconds still need to go up.
// - Every chunk is also written to the browser's private file system (OPFS) until the server
//   confirms it. If the tab crashes or the network drops, the next visit to /record finishes
//   the upload.

const CHUNK_MS = 2000;
const AUDIO_BITS = 128_000;
// Bitrate scales with the shared screen's size: about 4.7 Mbps at 1080p, 8 Mbps at 1440p.
// Screen text needs far more bits than a camera picture to stay sharp when you scroll.
function videoBitsFor(width, height) {
  const bits = Math.round((width || 1920) * (height || 1080) * 30 * 0.075);
  return Math.min(8_000_000, Math.max(3_000_000, bits));
}
// WebM first: Chrome's WebM recorder delivers a chunk every CHUNK_MS, which is what makes
// upload-while-recording work. Chrome's MP4 recorder holds everything until stop unless a
// keyframe interval is forced (only recent versions support that, and it can't be detected).
// The server re-encodes to MP4 in the background, so Safari viewers are covered either way.
const MIME_CANDIDATES = [
  "video/webm;codecs=vp9,opus",
  "video/webm;codecs=vp8,opus",
  "video/webm",
  "video/mp4;codecs=avc1.640028,opus",
  "video/mp4;codecs=avc1,mp4a.40.2",
  "video/mp4",
];

const s = {
  phase: "setup", // setup | starting | countdown | recording | paused | finishing | done | error
  countdown: 0,
  message: null,
  cameraOn: false,
  micOn: true,
  cameraId: "",
  micId: "",
  devices: [],
  bubble: "none", // none | pip | inline
  videoId: null,
  url: null,
  copied: false,
  mime: null,
  uploaded: 0,
  pending: 0,
  offline: false,
  // timing
  startedAt: 0,
  pausedTotal: 0,
  pausedAt: 0,
};

let cameraStream = null;
let micStream = null;
let displayStream = null;
let audioCtx = null;
let recorder = null;
let nextSeq = 0;
let queue = [];
let pumping = false;
let drainWaiters = [];
let tickTimer = null;
let pipWindow = null;
let inlineBubble = null;
let lockRelease = null;
let stopping = null;

// ---------- events ----------

function elapsedMs() {
  if (!s.startedAt) return 0;
  const end = s.phase === "paused" ? s.pausedAt : Date.now();
  return Math.max(0, end - s.startedAt - s.pausedTotal);
}

function emit() {
  const snapshot = {
    phase: s.phase,
    countdown: s.countdown,
    message: s.message,
    camera_on: s.cameraOn,
    mic_on: s.micOn,
    camera_id: s.cameraId,
    mic_id: s.micId,
    devices: s.devices,
    bubble: s.bubble,
    video_id: s.videoId,
    url: s.url,
    copied: s.copied,
    mime: s.mime,
    uploaded: s.uploaded,
    pending: queue.length,
    offline: s.offline,
    elapsed_ms: elapsedMs(),
    blur: touch.blur,
    light: touch.light,
    touch_note: touch.note,
  };
  window.dispatchEvent(new CustomEvent("reel:recorder", { detail: JSON.stringify(snapshot) }));
  updateBubbleControls();
}

function fail(message) {
  s.phase = "error";
  s.message = message;
  emit();
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------- devices ----------

export async function refreshDevices() {
  try {
    const all = await navigator.mediaDevices.enumerateDevices();
    s.devices = all
      .filter((d) => d.kind === "videoinput" || d.kind === "audioinput")
      .map((d, i) => ({
        id: d.deviceId,
        kind: d.kind === "videoinput" ? "camera" : "mic",
        label: d.label || (d.kind === "videoinput" ? `Camera ${i + 1}` : `Microphone ${i + 1}`),
      }));
  } catch (_) {
    s.devices = [];
  }
  emit();
}

// ---------- camera bubble ----------

const BUBBLE_CSS = `
  html,body{margin:0;height:100%;background:#111114;overflow:hidden;font-family:Inter,system-ui,sans-serif}
  .wrap{position:relative;width:100%;height:100%;display:flex;align-items:center;justify-content:center}
  video,canvas{width:min(100vw,100vh);height:min(100vw,100vh);border-radius:50%;object-fit:cover;transform:scaleX(-1);background:#222}
  canvas{position:absolute;inset:0;margin:auto}
  .bar{position:absolute;left:50%;bottom:10px;transform:translateX(-50%);display:flex;gap:4px;align-items:center;
       background:rgba(17,17,20,.92);padding:5px;border-radius:999px;box-shadow:0 6px 20px rgba(0,0,0,.35)}
  .bar[hidden]{display:none}
  button{border:0;cursor:pointer;display:grid;place-items:center;width:30px;height:30px;border-radius:999px;background:transparent;color:#fff}
  button:hover{background:rgba(255,255,255,.14)}
  button.stop{background:#e5484d}
  button.stop span{width:10px;height:10px;border-radius:2px;background:#fff}
  .time{color:#fff;font:600 12px/1 ui-monospace,SFMono-Regular,monospace;padding:0 6px;min-width:34px;text-align:center}
`;

function buildBubble(doc) {
  const style = doc.createElement("style");
  style.textContent = BUBBLE_CSS;
  doc.head.append(style);
  doc.title = "Gigaleads Share camera";
  const wrap = doc.createElement("div");
  wrap.className = "wrap";
  const video = doc.createElement("video");
  video.autoplay = true;
  video.muted = true;
  video.playsInline = true;
  video.id = "reel-cam";
  const bar = doc.createElement("div");
  bar.className = "bar";
  bar.hidden = true;
  bar.innerHTML =
    `<button class="stop" title="Stop & get link"><span></span></button><span class="time">0:00</span>` +
    `<button class="pause" title="Pause">${PAUSE_SVG}</button>`;
  bar.querySelector(".pause").addEventListener("click", () => (s.phase === "paused" ? resumeRecording() : pauseRecording()));
  bar.querySelector(".stop").addEventListener("click", () => stopRecording());
  wrap.append(video, bar);
  doc.body.append(wrap);
  return video;
}

const PAUSE_SVG = `<svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/></svg>`;
const PLAY_SVG = `<svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor"><path d="M7 4.5v15a1 1 0 0 0 1.5.9l12-7.5a1 1 0 0 0 0-1.8l-12-7.5A1 1 0 0 0 7 4.5Z"/></svg>`;

function bubbleDoc() {
  if (pipWindow) return pipWindow.document;
  if (inlineBubble) return inlineBubble.ownerDocument;
  return null;
}

function updateBubbleControls() {
  const doc = bubbleDoc();
  if (!doc) return;
  const bar = doc.querySelector(".bar");
  if (!bar) return;
  const active = s.phase === "recording" || s.phase === "paused";
  bar.hidden = !active;
  const pause = bar.querySelector(".pause");
  const want = s.phase === "paused" ? "play" : "pause";
  if (pause.dataset.icon !== want) {
    pause.dataset.icon = want;
    pause.innerHTML = want === "play" ? PLAY_SVG : PAUSE_SVG;
    pause.title = want === "play" ? "Resume" : "Pause";
  }
  bar.querySelector(".time").textContent = formatTime(elapsedMs());
}

function formatTime(ms) {
  const t = Math.floor(ms / 1000);
  const m = Math.floor(t / 60);
  const sec = String(t % 60).padStart(2, "0");
  return m >= 60 ? `${Math.floor(m / 60)}:${String(m % 60).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

async function openBubble() {
  // Must run before any `await` in the click handler: opening a PiP window needs the
  // user's click ("transient activation").
  if ("documentPictureInPicture" in window && !pipWindow) {
    try {
      pipWindow = await window.documentPictureInPicture.requestWindow({ width: 260, height: 260 });
      const video = buildBubble(pipWindow.document);
      pipWindow.addEventListener("pagehide", () => {
        pipWindow = null;
        if (s.cameraOn) setCamera(false, s.cameraId);
      });
      s.bubble = "pip";
      return video;
    } catch (e) {
      console.warn("Picture-in-Picture bubble unavailable, using in-page bubble", e);
    }
  }
  if (pipWindow) return pipWindow.document.getElementById("reel-cam");
  if (!inlineBubble) {
    // Fallback (Firefox/Safari or blocked PiP): a bubble in the page. It only shows up in the
    // recording if you record this tab or the whole screen with this tab visible.
    const host = document.createElement("div");
    host.id = "reel-inline-bubble";
    host.style.cssText = "position:fixed;left:24px;bottom:24px;width:200px;height:200px;z-index:2147483647";
    const frame = document.createElement("div");
    frame.style.cssText = "position:relative;width:100%;height:100%";
    host.append(frame);
    document.body.append(host);
    const style = document.createElement("style");
    style.textContent = `#reel-inline-bubble video,#reel-inline-bubble canvas{width:100%;height:100%;border-radius:50%;object-fit:cover;transform:scaleX(-1);background:#222;box-shadow:0 8px 30px rgba(0,0,0,.35)}#reel-inline-bubble canvas{position:absolute;inset:0}#reel-inline-bubble .bar{display:none}`;
    host.append(style);
    const video = document.createElement("video");
    video.autoplay = true;
    video.muted = true;
    video.playsInline = true;
    video.id = "reel-cam";
    frame.append(video);
    inlineBubble = host;
    s.bubble = "inline";
    return video;
  }
  return inlineBubble.querySelector("video");
}

function closeBubble() {
  stopTouchups();
  if (pipWindow) {
    const w = pipWindow;
    pipWindow = null;
    w.close();
  }
  if (inlineBubble) {
    inlineBubble.remove();
    inlineBubble = null;
  }
  s.bubble = "none";
}

// ---------- camera touch-ups ----------
//
// "Blur my background" and "Fix my lighting" run on this computer, on the camera bubble, so
// they're recorded with the screen. Blur uses MediaPipe's selfie segmentation (served from our
// own server, loaded only when someone turns blur on). Lighting is a gentle automatic
// brightness lift. The drawing loop runs on the bubble's own window, which stays visible while
// you present another tab, so it keeps going when this page is in the background.

const TOUCH_KEY = "gls.touchups";
const MEDIAPIPE = "/assets/vendor/mediapipe";
const touch = { blur: false, light: false, note: null };
let segmenter = null;
let segmenterLoading = null;
let fx = null; // the running effects loop and its canvases

function loadTouchPrefs() {
  try {
    const saved = JSON.parse(localStorage.getItem(TOUCH_KEY) || "{}");
    touch.blur = saved.blur === true;
    touch.light = saved.light === true;
  } catch (_) {}
}

function saveTouchPrefs() {
  try {
    localStorage.setItem(TOUCH_KEY, JSON.stringify({ blur: touch.blur, light: touch.light }));
  } catch (_) {}
}

/** Turns "blur" or "light" on or off, remembered in this browser. */
export async function setTouchup(name, on) {
  if (name !== "blur" && name !== "light") return;
  touch[name] = !!on;
  if (name === "blur") touch.note = null;
  saveTouchPrefs();
  emit();
  await syncTouchups();
}

async function loadSegmenter() {
  if (segmenter) return segmenter;
  if (!segmenterLoading) {
    segmenterLoading = (async () => {
      const vision = await import(`${MEDIAPIPE}/vision_bundle.mjs`);
      const files = await vision.FilesetResolver.forVisionTasks(`${MEDIAPIPE}/wasm`);
      segmenter = await vision.ImageSegmenter.createFromOptions(files, {
        baseOptions: { modelAssetPath: `${MEDIAPIPE}/selfie_segmenter.tflite`, delegate: "CPU" },
        runningMode: "VIDEO",
        outputCategoryMask: false,
        outputConfidenceMasks: true,
      });
      return segmenter;
    })().catch((e) => {
      segmenterLoading = null;
      throw e;
    });
  }
  return segmenterLoading;
}

function stopTouchups() {
  if (!fx) return;
  fx.stopped = true;
  if (fx.raf) fx.win.cancelAnimationFrame(fx.raf);
  fx.canvas.remove();
  fx = null;
}

async function syncTouchups() {
  const doc = bubbleDoc();
  const video = doc?.getElementById("reel-cam");
  if (!s.cameraOn || !video || (!touch.blur && !touch.light)) {
    stopTouchups();
    return;
  }
  if (touch.blur && !segmenter) {
    touch.note = "Getting background blur ready…";
    emit();
    try {
      await loadSegmenter();
      touch.note = null;
    } catch (e) {
      console.warn("Background blur unavailable", e);
      touch.blur = false;
      touch.note = "Background blur isn't available on this computer.";
    }
    emit();
    return syncTouchups(); // the camera may have changed while loading
  }
  if (fx && fx.video === video) return;
  stopTouchups();
  startTouchups(doc, video);
}

function startTouchups(doc, video) {
  const win = doc.defaultView;
  const canvas = doc.createElement("canvas");
  canvas.id = "reel-fx";
  video.after(canvas);
  const make = (d, w, h) => {
    const c = d.createElement("canvas");
    c.width = w;
    c.height = h;
    return c;
  };
  // Small canvases for the model input and the light meter live in this page.
  const seg = make(document, 256, 144);
  const meter = make(document, 32, 18);
  const state = {
    win, video, canvas, stopped: false, raf: 0,
    out: canvas.getContext("2d"),
    person: make(doc, 2, 2),
    mask: make(doc, 2, 2),
    seg, segCtx: seg.getContext("2d"),
    meterCtx: meter.getContext("2d", { willReadFrequently: true }),
    maskData: null, gain: 1, frame: 0, lastTs: 0, slow: false, failures: 0,
  };
  fx = state;
  const step = () => {
    if (state.stopped) return;
    try {
      drawTouchups(state);
      state.failures = 0;
    } catch (e) {
      if (++state.failures > 30) {
        console.warn("Camera touch-ups stopped", e);
        touch.blur = false;
        touch.note = "Background blur stopped working, so it's off.";
        emit();
        stopTouchups();
        return;
      }
    }
    state.raf = win.requestAnimationFrame(step);
  };
  state.raf = win.requestAnimationFrame(step);
}

function drawTouchups(st) {
  const v = st.video;
  const vw = v.videoWidth;
  const vh = v.videoHeight;
  if (!vw || !vh) return;
  const w = Math.min(vw, 640);
  const h = Math.round((w * vh) / vw);
  if (st.canvas.width !== w || st.canvas.height !== h) {
    st.canvas.width = st.person.width = w;
    st.canvas.height = st.person.height = h;
  }
  st.frame++;

  // Lighting: measure the picture a few times a second and lift dark faces smoothly.
  let filter = "none";
  if (touch.light) {
    if (st.frame % 8 === 1) {
      st.meterCtx.drawImage(v, 0, 0, 32, 18);
      const px = st.meterCtx.getImageData(0, 0, 32, 18).data;
      let sum = 0;
      for (let i = 0; i < px.length; i += 4) sum += 0.2126 * px[i] + 0.7152 * px[i + 1] + 0.0722 * px[i + 2];
      const mean = sum / (px.length / 4) / 255;
      const want = Math.min(1.8, Math.max(1, 0.48 / Math.max(mean, 0.05)));
      st.gain += (want - st.gain) * 0.3;
    }
    filter = `brightness(${st.gain.toFixed(3)}) contrast(1.05) saturate(1.06)`;
  }

  const out = st.out;
  if (!touch.blur || !segmenter) {
    out.filter = filter;
    out.drawImage(v, 0, 0, w, h);
    return;
  }

  // Blur: find the person, then draw a blurred background with the sharp person on top.
  // On slow computers the mask is refreshed every other frame.
  if (!st.slow || st.frame % 2 === 0 || !st.maskData) {
    const t0 = performance.now();
    st.segCtx.drawImage(v, 0, 0, st.seg.width, st.seg.height);
    const ts = Math.max(st.lastTs + 1, performance.now());
    st.lastTs = ts;
    const result = segmenter.segmentForVideo(st.seg, ts);
    const m = result.confidenceMasks?.[0];
    if (m) {
      const conf = m.getAsFloat32Array();
      if (!st.maskData || st.maskData.width !== m.width || st.maskData.height !== m.height) {
        st.mask.width = m.width;
        st.mask.height = m.height;
        st.maskData = new ImageData(m.width, m.height);
      }
      const a = st.maskData.data;
      for (let i = 0; i < conf.length; i++) a[i * 4 + 3] = conf[i] * 255;
      st.mask.getContext("2d").putImageData(st.maskData, 0, 0);
    }
    result.close?.();
    st.slow = performance.now() - t0 > 18;
  }

  const p = st.person.getContext("2d");
  p.globalCompositeOperation = "copy";
  p.filter = filter;
  p.drawImage(v, 0, 0, w, h);
  p.globalCompositeOperation = "destination-in";
  p.filter = "blur(2px)";
  p.drawImage(st.mask, 0, 0, w, h);
  p.globalCompositeOperation = "source-over";
  p.filter = "none";

  out.filter = `${filter === "none" ? "" : filter + " "}blur(${Math.round(w / 40)}px)`;
  const pad = Math.round(w / 20); // keeps the blurred edges from fading to black
  out.drawImage(v, -pad, -pad, w + pad * 2, h + pad * 2);
  out.filter = "none";
  out.drawImage(st.person, 0, 0);
}

export async function setCamera(on, deviceId) {
  s.cameraId = deviceId || "";
  if (!on) {
    s.cameraOn = false;
    cameraStream?.getTracks().forEach((t) => t.stop());
    cameraStream = null;
    closeBubble();
    emit();
    return;
  }
  const videoEl = await openBubble(); // first: needs the click
  try {
    cameraStream?.getTracks().forEach((t) => t.stop());
    cameraStream = await navigator.mediaDevices.getUserMedia({
      video: {
        deviceId: s.cameraId ? { exact: s.cameraId } : undefined,
        width: { ideal: 1280 },
        height: { ideal: 720 },
        frameRate: { ideal: 30 },
      },
      audio: false,
    });
    videoEl.srcObject = cameraStream;
    await videoEl.play().catch(() => {});
    s.cameraOn = true;
    syncTouchups();
    s.message = s.bubble === "pip" ? null : "Your browser can't float the camera bubble over other apps. Record this tab or your whole screen to include it.";
    await refreshDevices();
  } catch (e) {
    closeBubble();
    s.cameraOn = false;
    s.message = `Camera unavailable: ${e.message || e.name}`;
    emit();
  }
}

export async function setMicrophone(on, deviceId) {
  s.micId = deviceId || "";
  micStream?.getTracks().forEach((t) => t.stop());
  micStream = null;
  s.micOn = !!on;
  if (on) {
    try {
      micStream = await navigator.mediaDevices.getUserMedia({
        audio: {
          deviceId: s.micId ? { exact: s.micId } : undefined,
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
        video: false,
      });
      await refreshDevices();
      return;
    } catch (e) {
      s.micOn = false;
      s.message = `Microphone unavailable: ${e.message || e.name}`;
    }
  }
  emit();
}

// ---------- recording ----------

function pickMime() {
  if (typeof MediaRecorder === "undefined") return null;
  return MIME_CANDIDATES.find((m) => MediaRecorder.isTypeSupported(m)) || "";
}

function mixAudio(tracks) {
  if (tracks.length === 0) return [];
  if (tracks.length === 1) return tracks;
  audioCtx = new AudioContext();
  const dest = audioCtx.createMediaStreamDestination();
  for (const t of tracks) audioCtx.createMediaStreamSource(new MediaStream([t])).connect(dest);
  return dest.stream.getAudioTracks();
}

async function api(method, path, body, headers = {}) {
  const res = await fetch(path, {
    method,
    body,
    headers,
    credentials: "same-origin",
  });
  return res;
}

async function createVideo(title, mime) {
  const res = await api("POST", "/api/app/videos", JSON.stringify({ title, mime }), { "content-type": "application/json" });
  if (!res.ok) throw new Error(`Could not create video (${res.status}): ${await res.text()}`);
  return res.json();
}

export async function startRecording(title) {
  if (!["setup", "done", "error"].includes(s.phase)) return;
  if (!navigator.mediaDevices?.getDisplayMedia) return fail("This browser can't record the screen. Use Chrome or Edge.");
  const mime = pickMime();
  if (mime === null) return fail("This browser doesn't support MediaRecorder. Use Chrome or Edge.");

  Object.assign(s, { phase: "starting", message: null, videoId: null, url: null, copied: false, uploaded: 0, offline: false, startedAt: 0, pausedTotal: 0, pausedAt: 0 });
  if (!title || !title.trim()) title = defaultTitle();
  nextSeq = 0;
  queue = [];
  emit();

  try {
    displayStream = await navigator.mediaDevices.getDisplayMedia({
      video: { displaySurface: "monitor", frameRate: { ideal: 30, max: 30 }, width: { max: 2560 }, height: { max: 1440 } },
      audio: true,
      systemAudio: "include",
      selfBrowserSurface: "exclude",
      surfaceSwitching: "include",
      monitorTypeSurfaces: "include",
    });
  } catch (e) {
    s.phase = "setup";
    s.message = e.name === "NotAllowedError" ? "Screen sharing was cancelled." : `Couldn't start screen capture: ${e.message || e.name}`;
    emit();
    return;
  }

  // Ask for the mic after the screen picker (the picker needs the click; the mic doesn't).
  if (s.micOn && !micStream) await setMicrophone(true, s.micId);

  const videoTrack = displayStream.getVideoTracks()[0];
  // Tell the encoder to keep text sharp rather than motion smooth.
  if ("contentHint" in videoTrack) videoTrack.contentHint = "detail";
  const surface = videoTrack.getSettings?.().displaySurface;
  if (s.cameraOn && s.bubble === "pip" && surface && surface !== "monitor") {
    s.message = "Heads up: the camera bubble is only recorded when you share your entire screen.";
  }
  const audio = mixAudio([...(micStream?.getAudioTracks() ?? []), ...displayStream.getAudioTracks()]);
  const stream = new MediaStream([videoTrack, ...audio]);

  let created;
  try {
    const createPromise = createVideo(title, mime);
    // 3-2-1 while the server creates the video.
    for (let n = 3; n > 0; n--) {
      s.phase = "countdown";
      s.countdown = n;
      emit();
      await sleep(1000);
      if (s.phase !== "countdown") return; // cancelled during countdown
    }
    created = await createPromise;
  } catch (e) {
    cleanupStreams();
    return fail(e.message || String(e));
  }
  if (videoTrack.readyState === "ended") {
    cleanupStreams();
    s.phase = "setup";
    s.message = "Screen sharing stopped before recording started.";
    emit();
    return;
  }

  s.videoId = created.id;
  s.url = created.team_url;
  s.mime = mime || "video/webm";
  await holdLock(created.id);
  await writeBackupMeta({ id: created.id, mime: s.mime, stopped: false, updated: Date.now() });

  try {
    recorder = new MediaRecorder(stream, {
      mimeType: mime || undefined,
      videoBitsPerSecond: videoBitsFor(videoTrack.getSettings?.().width, videoTrack.getSettings?.().height),
      audioBitsPerSecond: AUDIO_BITS,
      // Keyframe every chunk: lets MP4 recorders (Safari) flush on time; ignored where unsupported.
      videoKeyFrameIntervalDuration: CHUNK_MS,
    });
  } catch (e) {
    cleanupStreams();
    return fail(`Couldn't start the recorder: ${e.message || e.name}`);
  }
  s.mime = recorder.mimeType || s.mime;
  recorder.ondataavailable = (e) => enqueueChunk(e.data);
  recorder.onerror = (e) => console.error("MediaRecorder error", e);
  videoTrack.addEventListener("ended", () => {
    // "Stop sharing" in Chrome's bar ends the recording.
    if (s.phase === "recording" || s.phase === "paused") stopRecording();
  });

  recorder.start(CHUNK_MS);
  s.phase = "recording";
  s.startedAt = Date.now();
  tickTimer = setInterval(emit, 250);
  emit();
}

function defaultTitle() {
  const d = new Date();
  const day = d.toLocaleDateString(undefined, { day: "numeric", month: "short" });
  const time = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `Recording ${day}, ${time}`;
}

export function pauseRecording() {
  if (s.phase !== "recording" || !recorder) return;
  recorder.pause();
  s.phase = "paused";
  s.pausedAt = Date.now();
  emit();
}

export function resumeRecording() {
  if (s.phase !== "paused" || !recorder) return;
  recorder.resume();
  s.pausedTotal += Date.now() - s.pausedAt;
  s.pausedAt = 0;
  s.phase = "recording";
  emit();
}

export async function stopRecording() {
  if (stopping) return stopping;
  if (s.phase !== "recording" && s.phase !== "paused") return;
  stopping = (async () => {
    if (s.phase === "paused") resumeRecording();
    const durationMs = elapsedMs();
    await new Promise((resolve) => {
      if (!recorder || recorder.state === "inactive") return resolve();
      recorder.addEventListener("stop", resolve, { once: true });
      recorder.stop(); // fires the final dataavailable before stop
    });
    clearInterval(tickTimer);
    cleanupStreams();
    s.phase = "finishing";
    s.startedAt = 0;
    emit();

    await writeBackupMeta({ id: s.videoId, mime: s.mime, stopped: true, total: nextSeq, duration_ms: durationMs, updated: Date.now() });
    await drained();
    try {
      await complete(s.videoId, nextSeq, durationMs, s.mime);
    } catch (e) {
      return fail(`Upload couldn't be finished: ${e.message}. It will resume next time you open the recorder.`);
    } finally {
      releaseLock();
    }
    await clearBackup(s.videoId);
    s.copied = await copyText(s.url);
    s.phase = "done";
    s.message = null;
    emit();
  })().finally(() => (stopping = null));
  return stopping;
}

export async function cancelRecording() {
  if (!["countdown", "recording", "paused"].includes(s.phase)) return;
  const id = s.videoId;
  const wasCountdown = s.phase === "countdown";
  s.phase = "setup";
  if (recorder && recorder.state !== "inactive") {
    recorder.ondataavailable = null;
    recorder.stop();
  }
  clearInterval(tickTimer);
  cleanupStreams();
  queue = [];
  Object.assign(s, { startedAt: 0, pausedTotal: 0, pausedAt: 0, videoId: null, url: null, message: wasCountdown ? null : "Recording discarded." });
  emit();
  if (id) {
    await api("DELETE", `/api/app/videos/${id}`).catch(() => {});
    await clearBackup(id);
  }
  releaseLock();
}

/** Back to the setup screen after a finished or failed recording. */
export function resetRecorder() {
  if (!["done", "error"].includes(s.phase)) return;
  Object.assign(s, { phase: "setup", message: null, videoId: null, url: null, copied: false, uploaded: 0, offline: false });
  emit();
}

function cleanupStreams() {
  displayStream?.getTracks().forEach((t) => t.stop());
  displayStream = null;
  if (audioCtx) {
    audioCtx.close().catch(() => {});
    audioCtx = null;
  }
}

// ---------- upload queue ----------

function enqueueChunk(blob) {
  if (!blob || blob.size === 0 || !s.videoId) return;
  const item = { id: s.videoId, seq: nextSeq++, blob };
  queue.push(item);
  saveBackupChunk(item.id, item.seq, blob);
  emit();
  pump();
}

async function putChunk(id, seq, blob) {
  const res = await api("PUT", `/api/app/videos/${id}/chunks/${seq}`, blob, { "content-type": "application/octet-stream" });
  if (!res.ok) {
    const err = new Error(`HTTP ${res.status}`);
    err.status = res.status;
    throw err;
  }
}

async function pump() {
  if (pumping) return;
  pumping = true;
  let delay = 1000;
  while (queue.length) {
    const item = queue[0];
    try {
      await putChunk(item.id, item.seq, item.blob);
      queue.shift();
      s.uploaded++;
      s.offline = false;
      delay = 1000;
      removeBackupChunk(item.id, item.seq);
      emit();
    } catch (e) {
      if (e.status && e.status >= 400 && e.status < 500 && e.status !== 408 && e.status !== 429) {
        // The server refused this chunk (e.g. the video was deleted). Don't retry forever.
        queue = [];
        fail(`Upload rejected by the server (${e.status}).`);
        break;
      }
      s.offline = true;
      emit();
      await sleep(delay);
      delay = Math.min(delay * 2, 30000);
    }
  }
  pumping = false;
  drainWaiters.splice(0).forEach((r) => r());
}

function drained() {
  if (!queue.length && !pumping) return Promise.resolve();
  return new Promise((r) => drainWaiters.push(r));
}

async function complete(id, chunkCount, durationMs, mime) {
  for (let attempt = 0; attempt < 5; attempt++) {
    const res = await api(
      "POST",
      `/api/app/videos/${id}/complete`,
      JSON.stringify({ chunk_count: chunkCount, duration_ms: Math.round(durationMs) || null, mime }),
      { "content-type": "application/json" },
    ).catch(() => null);
    if (res?.ok) return res.json();
    if (res?.status === 409) {
      // Server is missing some chunks: re-send them from the local backup.
      const { missing = [] } = await res.json().catch(() => ({}));
      for (const seq of missing) {
        const blob = await readBackupChunk(id, seq);
        if (!blob) throw new Error(`chunk ${seq} is missing and not in the local backup`);
        await putChunk(id, seq, blob);
      }
      continue;
    }
    if (res && res.status >= 400 && res.status < 500) throw new Error(`HTTP ${res.status}`);
    await sleep(1000 * 2 ** attempt);
  }
  throw new Error("server unreachable");
}

// ---------- local backup (OPFS) ----------

async function backupDir(id, create = true) {
  try {
    const root = await navigator.storage.getDirectory();
    return await root.getDirectoryHandle(`reel-${id}`, { create });
  } catch (_) {
    return null;
  }
}

async function writeFile(dir, name, data) {
  const fh = await dir.getFileHandle(name, { create: true });
  const w = await fh.createWritable();
  await w.write(data);
  await w.close();
}

async function writeBackupMeta(meta) {
  try {
    const dir = await backupDir(meta.id);
    if (dir) await writeFile(dir, "meta.json", JSON.stringify(meta));
  } catch (e) {
    console.warn("backup meta failed", e);
  }
}

async function saveBackupChunk(id, seq, blob) {
  try {
    const dir = await backupDir(id);
    if (dir) await writeFile(dir, `${seq}.part`, blob);
  } catch (e) {
    console.warn("local backup unavailable", e);
  }
}

async function removeBackupChunk(id, seq) {
  try {
    const dir = await backupDir(id, false);
    await dir?.removeEntry(`${seq}.part`);
  } catch (_) {}
}

async function readBackupChunk(id, seq) {
  try {
    const dir = await backupDir(id, false);
    const fh = await dir.getFileHandle(`${seq}.part`);
    return await fh.getFile();
  } catch (_) {
    return null;
  }
}

async function clearBackup(id) {
  try {
    const root = await navigator.storage.getDirectory();
    await root.removeEntry(`reel-${id}`, { recursive: true });
  } catch (_) {}
}

async function holdLock(id) {
  if (!navigator.locks) return;
  await new Promise((acquired) => {
    navigator.locks.request(`reel-rec-${id}`, () => {
      acquired();
      return new Promise((release) => (lockRelease = release));
    });
  });
}

function releaseLock() {
  lockRelease?.();
  lockRelease = null;
}

/** Finishes uploads left behind by a crashed tab or lost connection. */
async function recoverPendingUploads() {
  let root;
  try {
    root = await navigator.storage.getDirectory();
  } catch (_) {
    return;
  }
  for await (const [name, handle] of root.entries()) {
    if (handle.kind !== "directory" || !name.startsWith("reel-")) continue;
    const id = name.slice(5);
    const run = async () => {
      let meta;
      try {
        meta = JSON.parse(await (await (await handle.getFileHandle("meta.json")).getFile()).text());
      } catch (_) {
        return;
      }
      // Find every chunk still on disk and push it.
      let maxSeq = -1;
      const parts = [];
      for await (const [file, fh] of handle.entries()) {
        const m = /^(\d+)\.part$/.exec(file);
        if (m) {
          parts.push([Number(m[1]), fh]);
          maxSeq = Math.max(maxSeq, Number(m[1]));
        }
      }
      try {
        for (const [seq, fh] of parts.sort((a, b) => a[0] - b[0])) {
          await putChunk(id, seq, await fh.getFile());
          await handle.removeEntry(`${seq}.part`).catch(() => {});
        }
        const total = meta.total ?? maxSeq + 1;
        const done = await complete(id, total, meta.duration_ms ?? 0, meta.mime);
        await clearBackup(id);
        s.message = `Recovered an unfinished recording: ${done.team_url}`;
        emit();
      } catch (e) {
        if (e.status === 404 || e.status === 403 || e.message === "HTTP 404" || e.message === "HTTP 403") await clearBackup(id);
        else console.warn("recovery failed, will retry later", id, e);
      }
    };
    // Skip recordings that are still running in another tab.
    if (navigator.locks) await navigator.locks.request(`reel-rec-${id}`, { ifAvailable: true }, (lock) => (lock ? run() : null));
    else await run();
  }
}

// ---------- misc ----------

export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch (_) {
    // Clipboard needs page focus; fall back to a hidden textarea.
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.cssText = "position:fixed;opacity:0";
      document.body.append(ta);
      ta.select();
      const ok = document.execCommand("copy");
      ta.remove();
      return ok;
    } catch (_) {
      return false;
    }
  }
}

/** Saves `text` as a file (transcript downloads). */
export function downloadText(filename, text, mime) {
  const url = URL.createObjectURL(new Blob([text], { type: mime || "text/plain;charset=utf-8" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** Small per-browser preferences (e.g. a guest's name). Never throws. */
export function getStored(key) {
  try {
    return localStorage.getItem(key) || "";
  } catch (_) {
    return "";
  }
}

export function setStored(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch (_) {}
}

let initialized = false;

/** Call once when the record page mounts. Emits the current state. */
export function initRecorder() {
  document.documentElement.dataset.recorder = "ready"; // lets tests and the extension know we're live
  // Coming back to /record after a finished recording starts fresh.
  if (s.phase === "done" || s.phase === "error") Object.assign(s, { phase: "setup", message: null, videoId: null, url: null, copied: false });
  emit();
  if (initialized) return;
  initialized = true;
  loadTouchPrefs();
  refreshDevices();
  recoverPendingUploads();
  window.addEventListener("beforeunload", (e) => {
    if (["recording", "paused", "finishing"].includes(s.phase) || queue.length) {
      e.preventDefault();
      e.returnValue = "";
    }
  });
}
