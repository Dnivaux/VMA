// The web controller of VMA (Phase 8C, ADR 0022): one WebSocket, the parts of the state that
// change, compat calls back. No framework, no build step.
"use strict";

const $ = (id) => document.getElementById(id);
const state = { inputs: [], mix: {}, outputs: {}, shortcuts: [], match: null, titles: [], tally: {} };
let socket = null;
let nextId = 1;
let matchReceived = 0;
const pictures = new Map(); // "program" | input number → object URL
let page = localStorage.getItem("vma.page") || "mixer";
let titleEdits = {};
let titleShown = null;

// ---- Connection -----------------------------------------------------------------------------
function connect() {
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  socket = new WebSocket(`${scheme}//${location.host}/ws`);
  socket.binaryType = "arraybuffer";
  socket.onopen = () => {
    setLink("Connecté", "live");
    askImages();
  };
  socket.onclose = () => {
    setLink("Connexion perdue : nouvel essai…", "lost");
    setTimeout(connect, 1500);
  };
  socket.onmessage = (event) => {
    if (typeof event.data === "string") {
      const message = JSON.parse(event.data);
      if (message.state) {
        Object.assign(state, message.state);
        if (message.state.match) matchReceived = performance.now();
        render(Object.keys(message.state));
      }
      if (message.error) showError(message.error);
    } else {
      picture(new DataView(event.data), event.data);
    }
  };
}

function setLink(text, kind) {
  const el = $("link");
  el.textContent = text;
  el.className = `link ${kind}`;
}

function showError(text) {
  const el = $("error");
  el.textContent = text;
  el.hidden = false;
  clearTimeout(showError.timer);
  showError.timer = setTimeout(() => (el.hidden = true), 4000);
}

/// Sends a compat call: `{Function: "Cut", Input: "3"}`.
function call(params) {
  if (!socket || socket.readyState !== WebSocket.OPEN) {
    showError("Pas de connexion à VMA");
    return;
  }
  const clean = {};
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== "") clean[k] = String(v);
  }
  socket.send(JSON.stringify({ id: nextId++, call: clean }));
}

/// The pictures this page shows (none on the match, the titles, the tally).
function askImages() {
  if (!socket || socket.readyState !== WebSocket.OPEN) return;
  const wanted = page === "mixer" ? ["program", "inputs"] : page === "shortcuts" ? ["inputs"] : [];
  socket.send(JSON.stringify({ images: wanted }));
}

function picture(view, buffer) {
  const kind = view.getUint8(0);
  const number = view.getUint32(1, true);
  const key = kind === 0 ? "program" : number;
  const url = URL.createObjectURL(new Blob([buffer.slice(5)], { type: "image/jpeg" }));
  const old = pictures.get(key);
  pictures.set(key, url);
  for (const img of document.querySelectorAll(`img[data-picture="${key}"]`)) img.src = url;
  if (kind === 0) $("img-program").src = url;
  if (kind === 2 && number === state.mix.preview) $("img-preview").src = url;
  if (old) setTimeout(() => URL.revokeObjectURL(old), 1000);
}

// ---- Pages ----------------------------------------------------------------------------------
function show(name) {
  page = name;
  localStorage.setItem("vma.page", name);
  for (const tab of document.querySelectorAll("nav button")) {
    tab.setAttribute("aria-selected", String(tab.dataset.page === name));
  }
  for (const section of document.querySelectorAll(".page")) section.hidden = section.id !== name;
  askImages();
  render(Object.keys(state));
}

function inputName(n) {
  const input = state.inputs.find((i) => i.n === n);
  return input ? `${n} · ${input.name}` : "—";
}

function render(parts) {
  const has = (p) => parts.includes(p);
  if (has("shortcuts") || has("inputs")) renderShortcuts();
  if (has("mix") || has("inputs") || has("outputs") || has("tally")) renderMixer();
  if (has("match")) renderMatch();
  if (has("titles")) renderTitles();
  if (has("tally") || has("inputs")) renderTally();
}

function renderShortcuts() {
  const grid = $("shortcut-grid");
  grid.replaceChildren();
  $("no-shortcuts").hidden = state.shortcuts.length > 0;
  for (const s of state.shortcuts) {
    const b = document.createElement("button");
    if (s.colour) b.style.background = s.colour;
    if (s.input) {
      const img = document.createElement("img");
      img.dataset.picture = s.input;
      img.alt = "";
      if (pictures.has(s.input)) img.src = pictures.get(s.input);
      b.append(img);
    }
    b.append(document.createTextNode(s.title));
    b.onclick = () => call(s.call);
    grid.append(b);
  }
}

function renderMixer() {
  const mix = state.mix;
  $("cap-preview").textContent = `Preview · ${inputName(mix.preview)}`;
  $("cap-program").textContent = `Program · ${inputName(mix.program)}`;
  if (pictures.has(mix.preview)) $("img-preview").src = pictures.get(mix.preview);
  const transitions = $("transitions");
  transitions.replaceChildren();
  (mix.buttons || []).forEach((label, k) => {
    const b = document.createElement("button");
    b.className = "big";
    b.textContent = label;
    b.onclick = () => call({ Function: `Transition${k + 1}` });
    transitions.append(b);
  });
  $("ftb").classList.toggle("on", !!mix.ftb);
  $("rec").classList.toggle("on", !!state.outputs.recording);
  $("stream").classList.toggle("on", !!state.outputs.streaming);
  for (const b of document.querySelectorAll("button[data-overlay]")) {
    const shown = (mix.overlays || [])[Number(b.dataset.overlay) - 1];
    b.classList.toggle("on", shown !== null && shown !== undefined);
    b.title = shown ? inputName(shown) : "";
  }
  const grid = $("input-grid");
  grid.replaceChildren();
  for (const input of state.inputs) {
    const b = document.createElement("button");
    b.className = "tile";
    if ((state.tally.program || []).includes(input.n)) b.classList.add("program");
    else if ((state.tally.preview || []).includes(input.n)) b.classList.add("preview");
    const img = document.createElement("img");
    img.alt = "";
    img.dataset.picture = input.n;
    if (pictures.has(input.n)) img.src = pictures.get(input.n);
    const label = document.createElement("span");
    label.textContent = `${input.n} ${input.name}`;
    b.append(img, label);
    b.onclick = () => call({ Function: "PreviewInput", Input: input.n });
    grid.append(b);
  }
}

function clockText(ms, tenths) {
  const s = Math.floor(ms / 1000);
  const mm = String(Math.floor(s / 60)).padStart(2, "0");
  const ss = String(s % 60).padStart(2, "0");
  return tenths ? `${Math.floor(s / 60)}:${ss}.${Math.floor((ms % 1000) / 100)}` : `${mm}:${ss}`;
}

/// A running clock's value now, from what was received.
function running(clock) {
  if (!clock) return 0;
  if (!clock.running) return clock.ms;
  const elapsed = performance.now() - matchReceived;
  const value = clock.up ? clock.ms + elapsed : clock.ms - elapsed;
  return Math.max(0, clock.limit ? Math.min(value, clock.limit) : value);
}

function renderMatch() {
  const m = state.match;
  if (!m) return;
  for (const column of document.querySelectorAll(".team")) {
    const side = column.dataset.side;
    const t = side === "Home" ? m.home : m.away;
    column.replaceChildren();
    const title = document.createElement("h2");
    title.textContent = t.name;
    title.style.borderColor = t.colour;
    const score = document.createElement("p");
    score.className = "score";
    score.textContent = t.score;
    const plus = button("+1", "plus", () => call({ Function: "ScoreAdjust", SelectedName: side, Value: 1 }));
    const minus = button("−1", "mid", () => call({ Function: "ScoreAdjust", SelectedName: side, Value: -1 }));
    column.append(title, score, plus, minus);
    if (m.timeouts_on) {
      column.append(button(`Temps mort (${t.timeouts_left})`, "mid", () => call({ Function: "MatchTimeout", SelectedName: side })));
    }
    if (m.suspensions_on) {
      const pick = document.createElement("select");
      pick.setAttribute("aria-label", `Exclusion ${t.short}`);
      pick.append(new Option(`Exclusion ${t.short}…`, ""));
      for (const [number, name] of t.players) pick.append(new Option(`${number} · ${name}`, number));
      pick.onchange = () => {
        if (pick.value) call({ Function: "MatchSuspension", SelectedName: side, Value: pick.value });
        pick.value = "";
      };
      column.append(pick);
    }
  }
  $("period").textContent = m.period;
  $("clock-toggle").textContent = m.clock.running ? "Arrêter le chrono" : "Lancer le chrono";
  $("timeout").hidden = !m.timeout;
  $("timeout-end").hidden = !m.timeout;
  tickMatch();
}

/// The running clocks of the match, ten times a second.
function tickMatch() {
  const m = state.match;
  if (!m || page !== "match") return;
  const ms = running(m.clock);
  const el = $("match-clock");
  el.textContent = clockText(ms, !m.clock.up && ms < 60000);
  el.classList.toggle("stopped", !m.clock.running);
  if (m.timeout) $("timeout").textContent = `Temps mort ${m.timeout.team} : ${clockText(running(m.timeout.clock), false)}`;
  const list = $("suspensions");
  list.replaceChildren();
  for (const s of m.suspensions) {
    const li = document.createElement("li");
    li.textContent = `${s.team} n° ${s.number} · ${clockText(running(s.clock), false)}`;
    list.append(li);
  }
}
setInterval(tickMatch, 100);

function button(text, className, onclick) {
  const b = document.createElement("button");
  b.className = className;
  b.textContent = text;
  b.onclick = onclick;
  return b;
}

function renderTitles() {
  const select = $("title-select");
  const current = Number(select.value) || (state.titles[0] && state.titles[0].n);
  select.replaceChildren();
  for (const t of state.titles) select.append(new Option(`${t.n} · ${t.name}`, t.n));
  if (current) select.value = String(current);
  showTitle();
}

function currentTitle() {
  const n = Number($("title-select").value);
  return state.titles.find((t) => t.n === n);
}

function showTitle() {
  const t = currentTitle();
  const form = $("title-fields");
  if (!t) {
    form.replaceChildren();
    return;
  }
  if (titleShown !== t.n) {
    titleEdits = {};
    titleShown = t.n;
  }
  // Fields being typed keep their text.
  const focused = document.activeElement && document.activeElement.dataset.field;
  form.replaceChildren();
  for (const f of t.fields) {
    if (f.kind !== "text" && f.kind !== "number") continue;
    const label = document.createElement("label");
    label.textContent = f.name;
    label.htmlFor = `field-${f.name}`;
    const input = document.createElement("input");
    input.id = `field-${f.name}`;
    input.dataset.field = f.name;
    input.value = f.name in titleEdits ? titleEdits[f.name] : f.value;
    input.oninput = () => (titleEdits[f.name] = input.value);
    form.append(label, input);
    if (focused === f.name) input.focus();
  }
  const presets = $("title-presets");
  presets.replaceChildren();
  t.presets.forEach((name, k) => {
    const b = button(name || `Préréglage ${k + 1}`, t.preset === k ? "mid on" : "mid", () =>
      call({ Function: "SelectTitlePreset", Input: t.n, Value: k }));
    presets.append(b);
  });
  $("title-player").hidden = !t.players;
  if (t.players) {
    const team = (t.subject && t.subject.team) || "Home";
    $("player-team").value = team;
    const roster = state.match ? (team === "Home" ? state.match.home : state.match.away).players : [];
    const pick = $("player-number");
    pick.replaceChildren(new Option("personne", ""));
    for (const [number, name] of roster) pick.append(new Option(`${number} · ${name}`, number));
    pick.value = t.subject && t.subject.player ? String(t.subject.player) : "";
  }
  for (const b of document.querySelectorAll("button[data-title-overlay]")) {
    const shown = (state.mix.overlays || [])[Number(b.dataset.titleOverlay) - 1];
    b.classList.toggle("on", shown === t.n);
  }
}

function renderTally() {
  const select = $("tally-select");
  const current = select.value || localStorage.getItem("vma.tally") || "";
  select.replaceChildren(new Option("—", ""));
  for (const i of state.inputs) select.append(new Option(`${i.n} · ${i.name}`, i.n));
  select.value = current;
  const n = Number(select.value);
  const screen = $("tally-screen");
  const program = (state.tally.program || []).includes(n);
  const preview = !program && (state.tally.preview || []).includes(n);
  screen.className = `tally-screen${program ? " program" : preview ? " preview" : ""}`;
  $("tally-name").textContent = n ? inputName(n) : "";
}

// ---- Wiring ---------------------------------------------------------------------------------
for (const tab of document.querySelectorAll("nav button")) tab.onclick = () => show(tab.dataset.page);
for (const b of document.querySelectorAll("button[data-call]")) {
  b.addEventListener("click", () => call({ Function: b.dataset.call, Value: b.dataset.value }));
}
for (const b of document.querySelectorAll("button[data-overlay]")) {
  b.onclick = () => call({ Function: `OverlayInput${b.dataset.overlay}`, Input: state.mix.preview });
}
for (const b of document.querySelectorAll("button[data-title-overlay]")) {
  b.onclick = () => {
    const t = currentTitle();
    if (t) call({ Function: `OverlayInput${b.dataset.titleOverlay}`, Input: t.n });
  };
}
$("title-select").onchange = showTitle;
$("title-update").onclick = () => {
  const t = currentTitle();
  if (!t) return;
  for (const [field, value] of Object.entries(titleEdits)) {
    call({ Function: "SetText", Input: t.n, SelectedName: field, Value: value });
  }
  titleEdits = {};
};
$("title-revert").onclick = () => {
  titleEdits = {};
  showTitle();
};
const sendPlayer = () => {
  const t = currentTitle();
  if (t) call({ Function: "SetTitlePlayer", Input: t.n, SelectedName: $("player-team").value, Value: $("player-number").value });
};
$("player-team").onchange = () => {
  $("player-number").value = "";
  sendPlayer();
};
$("player-number").onchange = sendPlayer;
$("tally-select").onchange = () => {
  localStorage.setItem("vma.tally", $("tally-select").value);
  renderTally();
};

show(page);
connect();
