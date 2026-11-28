// The guest's page (ADR 0019, step 7B.5): the camera and the microphone sent by WHIP, the
// show (the Program and the guest's mix-minus) received by WHEP, both through the link in the
// address. No trickle ICE: each offer leaves once gathering is done. A session that drops
// calls again every 2 s until the guest leaves.
'use strict';

const link = location.pathname.split('/').filter(Boolean).pop() || '';
const $ = (id) => document.getElementById(id);
const RETRY_MS = 2000;
const GATHER_MS = 2000;

let stream = null;
let sending = null;   // { pc, location }
let receiving = null; // { pc, location }
let wanted = false;   // the guest asked to be on
let retry = null;
let meter = null;

function say(text, kind) {
  const state = $('state');
  state.textContent = text;
  state.className = kind || '';
}

async function devices() {
  const all = await navigator.mediaDevices.enumerateDevices();
  for (const [kind, select] of [['videoinput', $('camera')], ['audioinput', $('microphone')]]) {
    const current = select.value;
    select.replaceChildren();
    for (const d of all.filter((d) => d.kind === kind)) {
      const option = document.createElement('option');
      option.value = d.deviceId;
      option.textContent = d.label || (kind === 'videoinput' ? 'Caméra' : 'Micro');
      select.append(option);
    }
    if ([...select.options].some((o) => o.value === current)) select.value = current;
  }
}

async function open() {
  if (stream) for (const t of stream.getTracks()) t.stop();
  const camera = $('camera').value;
  const microphone = $('microphone').value;
  stream = await navigator.mediaDevices.getUserMedia({
    video: {
      deviceId: camera ? { exact: camera } : undefined,
      width: { ideal: 1280 },
      height: { ideal: 720 },
      frameRate: { ideal: 30 },
    },
    // Echo cancellation: the guest hears the show, the microphone must not send it back.
    audio: {
      deviceId: microphone ? { exact: microphone } : undefined,
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
    },
  });
  $('me').srcObject = stream;
  listen(stream);
  if (sending) {
    // A device changed while on: the tracks are swapped, the session goes on.
    for (const sender of sending.pc.getSenders()) {
      const track = stream.getTracks().find((t) => t.kind === sender.track?.kind);
      if (track) await sender.replaceTrack(track);
    }
  }
  applyMute();
}

function listen(s) {
  if (meter) meter.close();
  const tracks = s.getAudioTracks();
  if (!tracks.length) return;
  meter = new AudioContext();
  const analyser = meter.createAnalyser();
  analyser.fftSize = 512;
  meter.createMediaStreamSource(new MediaStream(tracks)).connect(analyser);
  const data = new Float32Array(analyser.fftSize);
  const ctx = meter;
  const draw = () => {
    if (ctx.state === 'closed') return;
    analyser.getFloatTimeDomainData(data);
    const peak = data.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
    $('level').style.width = `${Math.min(100, peak * 140)}%`;
    requestAnimationFrame(draw);
  };
  draw();
}

function gathered(pc) {
  if (pc.iceGatheringState === 'complete') return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => { if (pc.iceGatheringState === 'complete') resolve(); };
    pc.addEventListener('icegatheringstatechange', done);
    setTimeout(resolve, GATHER_MS);
  });
}

class Refused extends Error {
  constructor(status, text) { super(text); this.status = status; }
}

async function negotiate(pc, way) {
  await pc.setLocalDescription(await pc.createOffer());
  await gathered(pc);
  const answer = await fetch(`/${way}/${link}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/sdp' },
    body: pc.localDescription.sdp,
    cache: 'no-store',
  });
  if (answer.status !== 201) throw new Refused(answer.status, await answer.text());
  const location = answer.headers.get('Location');
  await pc.setRemoteDescription({ type: 'answer', sdp: await answer.text() });
  return location;
}

function watch(pc) {
  pc.addEventListener('connectionstatechange', () => {
    if (['failed', 'closed'].includes(pc.connectionState) && wanted) dropped();
    if (pc.connectionState === 'disconnected' && wanted) {
      setTimeout(() => { if (pc.connectionState === 'disconnected' && wanted) dropped(); }, 3000);
    }
    if (sending?.pc.connectionState === 'connected' && receiving?.pc.connectionState === 'connected') {
      say('En direct : vous êtes à l\'émission.', 'live');
    }
  });
}

async function connect() {
  say('Connexion…');
  const send = new RTCPeerConnection();
  for (const track of stream.getTracks()) send.addTransceiver(track, { direction: 'sendonly' });
  watch(send);
  sending = { pc: send, location: null };
  sending.location = await negotiate(send, 'whip');

  const receive = new RTCPeerConnection();
  receive.addTransceiver('video', { direction: 'recvonly' });
  receive.addTransceiver('audio', { direction: 'recvonly' });
  const show = new MediaStream();
  receive.addEventListener('track', (e) => {
    show.addTrack(e.track);
    $('show').srcObject = show;
    $('show-box').hidden = false;
  });
  watch(receive);
  receiving = { pc: receive, location: null };
  receiving.location = await negotiate(receive, 'whep');
}

async function hangUp(tell) {
  for (const session of [sending, receiving]) {
    if (!session) continue;
    if (tell && session.location) {
      fetch(session.location, { method: 'DELETE', keepalive: true }).catch(() => {});
    }
    session.pc.close();
  }
  sending = receiving = null;
  $('show').srcObject = null;
  $('show-box').hidden = true;
}

async function dropped() {
  await hangUp(true);
  if (!wanted || retry) return;
  say('Connexion perdue, nouvel essai…', 'warn');
  retry = setTimeout(() => { retry = null; join(); }, RETRY_MS);
}

async function join() {
  wanted = true;
  $('join').hidden = true;
  $('leave').hidden = false;
  $('mute').hidden = false;
  try {
    await connect();
  } catch (e) {
    await hangUp(true);
    if (e instanceof Refused && e.status === 404) {
      wanted = false;
      say('Ce lien n\'est plus valable : demandez-en un nouveau.', 'error');
      showButtons();
      return;
    }
    // 409: the previous session is not over yet (a dropped network); 503: not ready.
    say('Connexion impossible pour l\'instant, nouvel essai…', 'warn');
    if (wanted && !retry) retry = setTimeout(() => { retry = null; join(); }, RETRY_MS);
  }
}

function showButtons() {
  $('join').hidden = false;
  $('leave').hidden = true;
  $('mute').hidden = true;
}

async function leave() {
  wanted = false;
  if (retry) { clearTimeout(retry); retry = null; }
  await hangUp(true);
  showButtons();
  say('Vous avez quitté l\'émission.');
}

function applyMute() {
  const muted = $('mute').getAttribute('aria-pressed') === 'true';
  for (const t of stream?.getAudioTracks() || []) t.enabled = !muted;
}

$('join').addEventListener('click', join);
$('leave').addEventListener('click', leave);
$('mute').addEventListener('click', () => {
  const button = $('mute');
  const muted = button.getAttribute('aria-pressed') !== 'true';
  button.setAttribute('aria-pressed', String(muted));
  button.textContent = muted ? 'Rétablir le micro' : 'Couper le micro';
  applyMute();
});
for (const id of ['camera', 'microphone']) {
  $(id).addEventListener('change', () => open().catch((e) => say(`Périphérique indisponible : ${e.message}`, 'error')));
}
window.addEventListener('pagehide', () => hangUp(true));

(async () => {
  if (!navigator.mediaDevices?.getUserMedia) {
    say('Ce navigateur n\'ouvre pas la caméra ici : il faut une page sécurisée (https).', 'error');
    return;
  }
  try {
    await open();
    await devices();
    // The devices the browser opened, shown as chosen.
    for (const [kind, select] of [['video', $('camera')], ['audio', $('microphone')]]) {
      const id = stream.getTracks().find((t) => t.kind === kind)?.getSettings().deviceId;
      if (id && [...select.options].some((o) => o.value === id)) select.value = id;
    }
    say('Prêt. Vérifiez votre image et votre son, puis rejoignez.');
    $('join').disabled = false;
    // `#rejoindre` at the end of the link: joins at once (an unattended computer, the tests).
    if (location.hash === '#rejoindre') join();
  } catch (e) {
    say(`Caméra ou micro indisponible : ${e.message}`, 'error');
  }
})();
