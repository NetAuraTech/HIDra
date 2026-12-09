// HIDra UI — plain JS over the Tauri commands (no bundler; spec §6 / r1-C §7).
//
// The UI is a pure D-Bus client of the Core: every read is `invoke("snapshot")`
// and every edit is one command call the Core persists and pushes (ADR-0004).
// Binding edits land with a ~500 ms debounce — no Apply button (central rule,
// spec §6 / G2). The G502 X tab (ticket #20) follows the same rule: every edit
// pushes immediately; a failed push surfaces as a non-intrusive toast and is
// retried on the next change.

const $ = (id) => document.getElementById(id);

let state = null; // last UiSnapshot from the Core
let bindingTimer = null; // the ~500 ms debounce for Binding edits
let pendingBindings = null; // bindings not yet pushed (profile id + app ids)

// ---------------------------------------------------------------- commands

// No bundler (spec §6 / r1-C §7): call Tauri's IPC directly through the
// webview-injected internals — exactly what `@tauri-apps/api`'s `invoke`
// does, without the npm package. `window.__TAURI_INTERNALS__` is injected
// by the Tauri runtime before any page script runs.
function invoke(cmd, args = {}) {
  return window.__TAURI_INTERNALS__.invoke(cmd, args);
}

// ---------------------------------------------------------------- snapshot

async function refresh() {
  try {
    state = await invoke("snapshot");
    $("core-status").textContent = "Core live";
    $("core-status").classList.remove("err");
    render();
  } catch (e) {
    $("core-status").textContent = "Core unreachable";
    $("core-status").classList.add("err");
    banner(`Cannot reach the HIDra Core daemon: ${e}`);
  }
}

// ---------------------------------------------------------------- banners

function banner(text) {
  const el = document.createElement("div");
  el.className = "banner";
  el.textContent = text;
  $("banners").appendChild(el);
}

function renderBanners() {
  $("banners").replaceChildren();
  for (const c of state.conflicts) {
    banner(`Conflict: ${c.name} is running (${c.process}) — stop it to let HIDra own the devices.`);
  }
  for (const d of state.devices) {
    if (!d.online) {
      banner(`${d.kind} is offline (asleep or out of range) — the active Profile re-pushes on return.`);
    }
  }
  if (!state.per_app[0]) {
    banner(`Per-app switching needs the focus extension. ${state.per_app[1]}`);
  }
}

// ---------------------------------------------------------------- toasts

// A failed push (or any edit error) surfaces as a non-intrusive toast: a
// small message that fades after a few seconds (spec §6: nothing crashes,
// nothing is silent — but no modal interrupts the user).
function toast(text, kind = "err") {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = text;
  $("toasts").appendChild(el);
  setTimeout(() => el.remove(), 5000);
}

// An edit that failed: toast + refresh (the next change retries the push —
// the Core records the failure in its write history either way).
async function editOrToast(cmd, args) {
  try {
    await invoke(cmd, args);
    await refresh();
  } catch (e) {
    toast(String(e));
  }
}

// ---------------------------------------------------------------- tabs

// Tab switching (the pane show/hide the CSS drives via [hidden]).
const TABS = ["profiles", "g502x", "g915", "prox"];
function showTab(name) {
  for (const tab of TABS) {
    $(`tab-${tab}`).classList.toggle("active", tab === name);
    $(`pane-${tab}`).hidden = tab !== name;
  }
}

$("tab-profiles").onclick = () => showTab("profiles");
$("tab-g502x").onclick = () => showTab("g502x");
$("tab-g915").onclick = () => showTab("g915");
$("tab-prox").onclick = () => showTab("prox");

// ---------------------------------------------------------------- profiles

function renderProfiles() {
  const list = $("profile-list");
  list.replaceChildren();
  for (const p of state.profiles) {
    const li = document.createElement("li");
    li.className = p.is_active ? "active" : "";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = p.name;
    li.appendChild(name);
    if (p.is_default) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = "Default";
      li.appendChild(tag);
    }
    if (p.is_active) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = "Active";
      li.appendChild(tag);
    }
    const rename = document.createElement("button");
    rename.textContent = "Rename";
    rename.onclick = async (ev) => {
      ev.stopPropagation();
      const next = prompt("Profile name:", p.name);
      if (next && next !== p.name) {
        await invoke("rename_profile", { id: p.id, name: next });
        await refresh();
      }
    };
    li.appendChild(rename);
    const dup = document.createElement("button");
    dup.textContent = "Duplicate";
    dup.onclick = async (ev) => {
      ev.stopPropagation();
      await invoke("duplicate_profile", { id: p.id });
      await refresh();
    };
    li.appendChild(dup);
    // The Default Profile is undeletable (spec §6) — no button at all.
    if (!p.is_default) {
      const del = document.createElement("button");
      del.className = "danger";
      del.textContent = "Delete";
      del.onclick = async (ev) => {
        ev.stopPropagation();
        if (confirm(`Delete Profile "${p.name}"?`)) {
          try {
            await invoke("delete_profile", { id: p.id });
          } catch (e) {
            banner(String(e));
          }
          await refresh();
        }
      };
      li.appendChild(del);
    }
    li.onclick = async () => {
      if (!p.is_active) {
        await invoke("set_active_profile", { id: p.id });
        await refresh();
      }
    };
    list.appendChild(li);
  }
}

// ---------------------------------------------------------------- bindings

function bindingsFor(profileId) {
  const b = state.bindings.find((b) => b.profile_id === profileId);
  return b ? [...b.app_ids] : [];
}

function renderBindingEditor() {
  const sel = $("binding-profile");
  const prev = sel.value;
  sel.replaceChildren();
  for (const p of state.profiles) {
    const opt = document.createElement("option");
    opt.value = p.id;
    opt.textContent = p.name;
    sel.appendChild(opt);
  }
  if (prev && state.profiles.some((p) => p.id === sel.value)) sel.value = prev;
  else if (state.profiles.length) sel.value = state.active_profile;
  renderChips();
}

function renderChips() {
  const chips = $("binding-chips");
  chips.replaceChildren();
  const profileId = $("binding-profile").value;
  if (!profileId) return;
  for (const appId of bindingsFor(profileId)) {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = appId;
    li.appendChild(span);
    const rm = document.createElement("button");
    rm.className = "danger";
    rm.textContent = "×";
    rm.title = "Remove";
    rm.onclick = () => {
      const next = bindingsFor(profileId).filter((a) => a !== appId);
      scheduleBindings(profileId, next);
      renderChips();
    };
    li.appendChild(rm);
    chips.appendChild(li);
  }
}

// Debounced save (~500 ms): edits push to the Core immediately after the
// last keystroke / chip removal — no Apply button (central rule, ADR-0004).
function scheduleBindings(profileId, appIds) {
  pendingBindings = { profileId, appIds };
  clearTimeout(bindingTimer);
  bindingTimer = setTimeout(async () => {
    const { profileId, appIds } = pendingBindings;
    pendingBindings = null;
    try {
      await invoke("set_profile_bindings", { profileId, appIds });
      await refresh();
    } catch (e) {
      banner(String(e));
    }
  }, 500);
}

function addBindingFromInput() {
  const input = $("binding-input");
  const appId = input.value.trim();
  if (!appId) return;
  if (appId.includes("*") || appId.includes("?")) {
    banner("Wildcards are not supported in v1 — enter a full WM_CLASS.");
    return;
  }
  const profileId = $("binding-profile").value;
  if (!profileId) return;
  const next = bindingsFor(profileId);
  if (!next.some((a) => a.toLowerCase() === appId.toLowerCase())) {
    next.push(appId);
    scheduleBindings(profileId, next);
    renderChips();
  }
  input.value = "";
}

async function refreshSuggestions() {
  try {
    const apps = await invoke("window_list");
    const dl = $("app-suggestions");
    dl.replaceChildren();
    for (const a of apps) {
      const opt = document.createElement("option");
      opt.value = a;
      dl.appendChild(opt);
    }
  } catch {
    // The extension is absent — manual entry still works (spec §6).
  }
}

// ---------------------------------------------------------------- devices

function renderDevices() {
  const list = $("device-list");
  list.replaceChildren();
  for (const d of state.devices) {
    const li = document.createElement("li");
    const kind = document.createElement("strong");
    kind.textContent = d.kind;
    li.appendChild(kind);
    if (d.online) {
      const b = document.createElement("span");
      b.className = "battery";
      b.textContent = d.battery || "battery unknown";
      li.appendChild(b);
    } else {
      const off = document.createElement("span");
      off.className = "offline";
      off.textContent = "offline";
      li.appendChild(off);
    }
    list.appendChild(li);
  }
}

// ---------------------------------------------------------------- G502 X tab

// The 5 known G502 X standard buttons (evdev codes) — the rows of the
// standard-button table. The UI edits the table; capture-to-bind itself stays
// with the `hidra capture` CLI (the daemon never runs a capture session).
//
// `defaultAction` is the button's natural action when the user has not
// overridden it: an unmapped button passes through (the capture engine's
// `Pass`), so the dropdown defaults to the button's own click rather than
// "none" — "none" now means *disable* (the engine drops the event), an
// explicit choice, not the resting state.
const STANDARD_BUTTONS = [
  { code: 272, label: "Left click", defaultAction: { kind: "click", arg: "272" } },
  { code: 273, label: "Right click", defaultAction: { kind: "click", arg: "273" } },
  { code: 274, label: "Middle click", defaultAction: { kind: "click", arg: "274" } },
  { code: 275, label: "Back", defaultAction: { kind: "click", arg: "275" } },
  { code: 276, label: "Forward", defaultAction: { kind: "click", arg: "276" } },
];

// The DPI presets (spec §6: the slider + these one-tap presets).
const DPI_PRESETS = [400, 800, 1600, 3200, 6400, 12800, 25600];

// The polling-rate options (ms → Hz); the select's values are the ms.
const POLLING_RATES = [
  { ms: 8, hz: 125 },
  { ms: 4, hz: 250 },
  { ms: 2, hz: 500 },
  { ms: 1, hz: 1000 },
];

// The G502 X fake / real device kind as reported by `ListDevices`.
const G502X_KIND = "G502 X";

// The tab's read state: is the G502 X present, and is it online?
function g502Device() {
  return state.devices.find((d) => d.kind === G502X_KIND) || null;
}

function renderG502X() {
  const dev = g502Device();
  const g = state.g502;
  const online = dev ? dev.online : false;

  // Header: battery + offline badge; offline = greyed + badge, nothing editable.
  $("pane-g502x").classList.toggle("greyed", !online);
  $("g502-offline").hidden = online;
  $("g502-offline-hint").hidden = online;
  const batt = $("g502-battery");
  if (dev && dev.online) {
    batt.textContent = dev.battery ? `Battery ${dev.battery}` : "battery unknown";
    batt.hidden = false;
  } else {
    batt.hidden = true;
  }
  const disabled = !online;
  for (const el of document.querySelectorAll("#pane-g502x input, #pane-g502x select, #pane-g502x button")) {
    el.disabled = disabled;
  }

  renderDpi(g, disabled);
  renderPolling(g, disabled);
  renderHires(g, disabled);
  renderStandardTable(g, disabled);
  renderFirmwareTable(g, disabled);
  renderMacros(g, disabled);
  renderOnboard();
}

function renderDpi(g, disabled) {
  const slider = $("dpi-slider");
  slider.value = g.dpi;
  slider.disabled = disabled;
  $("dpi-value").textContent = `${g.dpi} DPI`;
  const presets = $("dpi-presets");
  presets.replaceChildren();
  for (const dpi of DPI_PRESETS) {
    const chip = document.createElement("button");
    chip.type = "button";
    chip.className = dpi === g.dpi ? "tag preset-active" : "tag";
    chip.textContent = dpi;
    chip.disabled = disabled;
    chip.onclick = () => editOrToast("set_dpi", { dpi });
    presets.appendChild(chip);
  }
}

function renderPolling(g, disabled) {
  const sel = $("polling-rate");
  sel.value = String(g.report_rate_ms);
  sel.disabled = disabled;
  sel.onchange = () => editOrToast("set_polling_rate", { ms: Number(sel.value) });
}

function renderHires(g, disabled) {
  const box = $("hires-wheel");
  box.checked = g.hires_wheel;
  box.disabled = disabled;
  box.onchange = () => editOrToast("set_hires_wheel", { on: box.checked });
}

// The action editor: a kind select (key / click / Macro / disable) + an arg
// input. The same widget backs both remap tables (standard + firmware).
// `defaultAction` is what the dropdown shows when the button has no explicit
// mapping (the standard table passes each button's natural click; the
// firmware table passes null — a firmware slot with no binding does nothing).
function actionEditor(mapping, onSave, onClear, disabled, defaultAction) {
  const wrap = document.createElement("td");
  wrap.className = "action-cell";
  const kind = document.createElement("select");
  kind.className = "kind";
  for (const [value, label] of [
    ["key", "key"],
    ["click", "click"],
    ["macro", "Macro"],
    ["none", "disable"],
  ]) {
    const opt = document.createElement("option");
    opt.value = value;
    opt.textContent = label;
    kind.appendChild(opt);
  }
  // No explicit mapping → the button's default action (or "none" when the
  // caller passed no default, e.g. an unbound firmware slot).
  const effective = mapping || defaultAction || { kind: "none", arg: "" };
  kind.value = effective.kind;
  kind.disabled = disabled;
  const arg = document.createElement("input");
  arg.type = "text";
  arg.placeholder = effective.arg;
  arg.disabled = disabled || kind.value === "none";
  kind.onchange = () => {
    arg.disabled = disabled || kind.value === "none";
  };
  const save = document.createElement("button");
  save.type = "button";
  save.textContent = "Set";
  save.disabled = disabled;
  save.onclick = () => onSave(kind.value, arg.value.trim());
  const clear = document.createElement("button");
  clear.type = "button";
  clear.className = "danger";
  clear.textContent = "×";
  clear.title = "Clear";
  clear.disabled = disabled;
  clear.onclick = onClear;
  wrap.appendChild(kind);
  wrap.appendChild(arg);
  wrap.appendChild(save);
  wrap.appendChild(clear);
  return wrap;
}

function renderStandardTable(g, disabled) {
  const tbody = $("standard-table").querySelector("tbody");
  tbody.replaceChildren();
  for (const btn of STANDARD_BUTTONS) {
    const mapping = g.standard.find((m) => m.input === btn.code) || null;
    const tr = document.createElement("tr");
    const label = document.createElement("td");
    label.textContent = `${btn.label} (${btn.code})`;
    tr.appendChild(label);
    tr.appendChild(
      actionEditor(
        mapping,
        (kind, arg) =>
          editOrToast("set_standard_mapping", { button: btn.code, kind, arg }),
        () => editOrToast("clear_standard_mapping", { button: btn.code }),
        disabled,
        btn.defaultAction
      )
    );
    tbody.appendChild(tr);
  }
}

function renderFirmwareTable(g, disabled) {
  // Rows for learned slots only (slot_map ∪ firmware bindings); empty slot_map
  // → the "run discovery" panel (story 7: the UI shows the exact command).
  const slots = new Set(g.slot_map.map((e) => e.slot));
  for (const m of g.firmware) slots.add(m.input);
  const discovery = $("firmware-discovery");
  const table = $("firmware-table");
  if (slots.size === 0) {
    discovery.hidden = false;
    table.hidden = true;
    return;
  }
  discovery.hidden = true;
  table.hidden = false;
  const tbody = table.querySelector("tbody");
  tbody.replaceChildren();
  const ordered = [...slots].sort((a, b) => a - b);
  for (const slot of ordered) {
    const learned = g.slot_map.find((e) => e.slot === slot);
    const mapping = g.firmware.find((m) => m.input === slot) || null;
    const tr = document.createElement("tr");
    const label = document.createElement("td");
    label.textContent = learned
      ? `Slot ${slot} (button ${learned.button})`
      : `Slot ${slot}`;
    tr.appendChild(label);
    tr.appendChild(
      actionEditor(
        mapping,
        (kind, arg) =>
          editOrToast("set_button_mapping", { slot, kind, arg }),
        () => editOrToast("clear_button_mapping", { slot }),
        disabled
      )
    );
    tbody.appendChild(tr);
  }
}

// The macro editor: a row list per Macro (name = id, steps with add /
// remove / reorder). Macros belong to the active Profile.
function renderMacros(g, disabled) {
  const list = $("macro-list");
  list.replaceChildren();
  for (const macro of g.macros) {
    const box = document.createElement("div");
    box.className = "macro";
    const head = document.createElement("div");
    head.className = "row";
    const name = document.createElement("strong");
    name.textContent = macro.id;
    head.appendChild(name);
    const del = document.createElement("button");
    del.type = "button";
    del.className = "danger";
    del.textContent = "Delete Macro";
    del.disabled = disabled;
    del.onclick = () => editOrToast("delete_macro", { id: macro.id });
    head.appendChild(del);
    box.appendChild(head);

    const steps = document.createElement("ul");
    steps.className = "macro-steps";
    macro.steps.forEach((step, i) => {
      const li = document.createElement("li");
      const text = document.createElement("span");
      text.textContent = `${step.kind} ${step.code}${step.delay_ms ? ` @${step.delay_ms}ms` : ""}`;
      li.appendChild(text);
      const up = document.createElement("button");
      up.type = "button";
      up.textContent = "↑";
      up.title = "Move up";
      up.disabled = disabled || i === 0;
      up.onclick = () => moveStep(macro, i, -1);
      li.appendChild(up);
      const down = document.createElement("button");
      down.type = "button";
      down.textContent = "↓";
      down.title = "Move down";
      down.disabled = disabled || i === macro.steps.length - 1;
      down.onclick = () => moveStep(macro, i, +1);
      li.appendChild(down);
      const rm = document.createElement("button");
      rm.type = "button";
      rm.className = "danger";
      rm.textContent = "×";
      rm.title = "Remove step";
      rm.disabled = disabled;
      rm.onclick = () => removeStep(macro, i);
      li.appendChild(rm);
      steps.appendChild(li);
    });
    box.appendChild(steps);

    const add = document.createElement("div");
    add.className = "row";
    const kind = document.createElement("select");
    for (const [value, label] of [
      ["press", "press"],
      ["release", "release"],
    ]) {
      const opt = document.createElement("option");
      opt.value = value;
      opt.textContent = label;
      kind.appendChild(opt);
    }
    const code = document.createElement("input");
    code.type = "text";
    code.placeholder = "key (code or name)";
    code.size = 10;
    const delay = document.createElement("input");
    delay.type = "number";
    delay.placeholder = "delay ms";
    delay.min = "0";
    delay.size = 8;
    const addBtn = document.createElement("button");
    addBtn.type = "button";
    addBtn.textContent = "Add step";
    addBtn.disabled = disabled;
    addBtn.onclick = () => {
      const c = code.value.trim();
      if (!c) return;
      const d = Number(delay.value) || 0;
      addStep(macro, { kind: kind.value, code: c, delay_ms: d });
    };
    add.appendChild(kind);
    add.appendChild(code);
    add.appendChild(delay);
    add.appendChild(addBtn);
    box.appendChild(add);
    list.appendChild(box);
  }
}

// Step edits replace the full list (`set_macro_steps` is the editor's single
// write path — add / remove / reorder all land there).
async function saveMacroSteps(macro, steps) {
  await editOrToast("set_macro_steps", {
    id: macro.id,
    steps: steps.map((s) => ({
      kind: s.kind,
      code: s.code,
      delayMs: s.delay_ms,
    })),
  });
}

function addStep(macro, step) {
  saveMacroSteps(macro, [...macro.steps, step]);
}

function removeStep(macro, i) {
  const next = [...macro.steps];
  next.splice(i, 1);
  saveMacroSteps(macro, next);
}

function moveStep(macro, i, dir) {
  const next = [...macro.steps];
  const j = i + dir;
  if (j < 0 || j >= next.length) return;
  [next[i], next[j]] = [next[j], next[i]];
  saveMacroSteps(macro, next);
}

function renderOnboard() {
  const o = state.onboard;
  $("onboard-mode").textContent = o.mode;
  const list = $("onboard-list");
  list.replaceChildren();
  for (const p of o.profiles) {
    const li = document.createElement("li");
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = p.name;
    li.appendChild(name);
    if (p.active) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = "Active";
      li.appendChild(tag);
    }
    list.appendChild(li);
  }
}

// ---------------------------------------------------------------- G915 tab

// The tab's read state: is the G915 present, and is it online?
function g915Device() {
  return state.devices.find((d) => d.kind === "G915") || null;
}

// The G-key rows, in the report order the divert uses (stable indices:
// G1–G5 = 1..5, M1–M3 = 6..8, MR = 9).
const GKEY_LABELS = ["G1", "G2", "G3", "G4", "G5", "M1", "M2", "M3", "MR"];

// The EQ presets: G HUB's 5-band presentation mapped onto the feature's 10
// real bands (a UI decision — the 5 low bands and the 5 high bands; the
// dB values are the UI's own, applied in one write to all 10 bands).
const EQ_PRESETS = [
  { name: "Flat", gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
  { name: "Vocal", gains: [-3, -2, 0, 3, 5, 4, 2, 0, -2, -3] },
  { name: "Bass", gains: [6, 6, 4, 2, 0, -1, -1, 0, 0, 0] },
  { name: "Treble", gains: [0, 0, 0, 0, 1, 2, 4, 6, 6, 6] },
];

function renderG915() {
  const dev = g915Device();
  const g = state.g915;
  const online = dev ? dev.online : false;

  // Header: battery + offline badge; offline = greyed + badge, nothing editable.
  $("pane-g915").classList.toggle("greyed", !online);
  $("g915-offline").hidden = online;
  $("g915-offline-hint").hidden = online;
  const batt = $("g915-battery");
  if (dev && dev.online) {
    batt.textContent = dev.battery ? `Battery ${dev.battery}` : "battery unknown";
    batt.hidden = false;
  } else {
    batt.hidden = true;
  }
  const disabled = !online;
  for (const el of document.querySelectorAll("#pane-g915 input, #pane-g915 select, #pane-g915 button")) {
    el.disabled = disabled;
  }

  renderG915Brightness(g, disabled);
  renderG915Polling(g, disabled);
  renderG915GkeyTable(g, disabled);
  renderG915KeyTable(g, disabled);
  renderG915Host(g);
  renderG915Onboard(g.onboard);
}

function renderG915Brightness(g, disabled) {
  const slider = $("g915-brightness-slider");
  slider.value = g.brightness;
  slider.disabled = disabled;
  $("g915-brightness-value").textContent = `${g.brightness}%`;
}

function renderG915Polling(g, disabled) {
  const sel = $("g915-polling-rate");
  sel.value = String(g.report_rate_ms);
  sel.disabled = disabled;
  sel.onchange = () => editOrToast("set_g915_polling_rate", { ms: Number(sel.value) });
}

// The G-key table: every row is always shown (unbound rows carry a "none"
// editor — binding a key is the divert, the standing re-arm re-pushes it on
// every Activation).
function renderG915GkeyTable(g, disabled) {
  const tbody = $("g915-gkey-table").querySelector("tbody");
  tbody.replaceChildren();
  for (let index = 1; index <= 9; index++) {
    const mapping = g.gkeys.find((m) => m.input === index) || null;
    const tr = document.createElement("tr");
    const label = document.createElement("td");
    label.textContent = GKEY_LABELS[index - 1];
    tr.appendChild(label);
    tr.appendChild(
      actionEditor(
        mapping,
        (kind, arg) => editOrToast("set_g915_gkey_mapping", { key: index, kind, arg }),
        () => editOrToast("clear_g915_gkey_mapping", { key: index }),
        disabled
      )
    );
    tbody.appendChild(tr);
  }
}

// The standard-key table: the learned host-side capture rows only (a row
// without a binding is noise — the `hidra capture` engine fills it in).
function renderG915KeyTable(g, disabled) {
  const tbody = $("g915-key-table").querySelector("tbody");
  tbody.replaceChildren();
  for (const mapping of g.keys) {
    const tr = document.createElement("tr");
    const label = document.createElement("td");
    label.textContent = `Key ${mapping.input}`;
    tr.appendChild(label);
    tr.appendChild(
      actionEditor(
        mapping,
        (kind, arg) => editOrToast("set_g915_key_mapping", { key: mapping.input, kind, arg }),
        () => editOrToast("clear_g915_key_mapping", { key: mapping.input }),
        disabled
      )
    );
    tbody.appendChild(tr);
  }
}

// The read-only host info (feature 0x1814): the current host index (0-based,
// 0 when the read degrades — then the badge says "unknown").
function renderG915Host(g) {
  const badge = $("g915-host");
  badge.textContent =
    g.host_count > 0
      ? `${g.current_host + 1} of ${g.host_count}`
      : "unknown";
}

function renderG915Onboard(o) {
  $("g915-onboard-mode").textContent = o.mode;
  const list = $("g915-onboard-list");
  list.replaceChildren();
  for (const p of o.profiles) {
    const li = document.createElement("li");
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = p.name;
    li.appendChild(name);
    if (p.active) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = "Active";
      li.appendChild(tag);
    }
    list.appendChild(li);
  }
}

// ---------------------------------------------------------------- PRO X tab

// The tab's read state: is the PRO X present, and is it online?
function proxDevice() {
  return state.devices.find((d) => d.kind === "PRO X") || null;
}

// Pending EQ gains (one debounced write per drag burst) and the band
// sliders' current values.
let proxGainValues = null;
let eqTimer = null;

function renderProX() {
  const dev = proxDevice();
  const p = state.prox;
  const online = dev ? dev.online : false;

  // Header: battery + offline badge; offline = greyed + badge, nothing editable.
  $("pane-prox").classList.toggle("greyed", !online);
  $("prox-offline").hidden = online;
  $("prox-offline-hint").hidden = online;
  const batt = $("prox-battery");
  if (dev && dev.online) {
    batt.textContent = dev.battery ? `Battery ${dev.battery}` : "battery unknown";
    batt.hidden = false;
  } else {
    batt.hidden = true;
  }
  const disabled = !online;
  for (const el of document.querySelectorAll("#pane-prox input, #pane-prox select, #pane-prox button")) {
    el.disabled = disabled;
  }

  proxGainValues = p.eq;
  renderEqPresets(p.eq, disabled);
  renderEqBands(p.eq, disabled);
  renderProXSidetone(p, disabled);
}

function renderEqPresets(eq, disabled) {
  const chips = $("prox-eq-presets");
  chips.replaceChildren();
  const badge = $("prox-eq-preset");
  const isFlat = EQ_PRESETS[0].gains.every((v, i) => eq[i] === v);
  badge.textContent = isFlat ? "Flat" : "Custom";
  for (const preset of EQ_PRESETS) {
    const chip = document.createElement("button");
    chip.type = "button";
    const active = preset.gains.every((v, i) => eq[i] === v);
    chip.className = active ? "tag preset-active" : "tag";
    chip.textContent = preset.name;
    chip.disabled = disabled;
    chip.onclick = () => {
      proxGainValues = [...preset.gains];
      renderEqBands(proxGainValues, disabled);
      editOrToast("set_prox_eq", { gains: proxGainValues });
    };
    chips.appendChild(chip);
  }
}

// The 10 band sliders: signed dB (−12..+12), a drag debounced ~500 ms — the
// whole vector lands in one write (the feature has no per-band write).
function renderEqBands(eq, disabled) {
  const wrap = $("prox-eq-bands");
  wrap.replaceChildren();
  for (let band = 0; band < 10; band++) {
    const row = document.createElement("div");
    row.className = "eq-band";
    const label = document.createElement("label");
    label.textContent = `Band ${band + 1}`;
    const slider = document.createElement("input");
    slider.type = "range";
    slider.min = "-12";
    slider.max = "12";
    slider.step = "1";
    slider.value = String(eq[band] ?? 0);
    slider.disabled = disabled;
    const value = document.createElement("span");
    value.className = "eq-value";
    value.textContent = `${eq[band] ?? 0} dB`;
    slider.oninput = () => {
      value.textContent = `${slider.value} dB`;
      proxGainValues[band] = Number(slider.value);
      scheduleEqPush(disabled);
    };
    row.appendChild(label);
    row.appendChild(slider);
    row.appendChild(value);
    wrap.appendChild(row);
  }
}

// The debounced EQ write: one push per drag burst, the last vector wins.
function scheduleEqPush(disabled) {
  if (disabled) return;
  clearTimeout(eqTimer);
  eqTimer = setTimeout(() => {
    if (proxGainValues) {
      editOrToast("set_prox_eq", { gains: proxGainValues });
    }
  }, 500);
}

function renderProXSidetone(p, disabled) {
  const slider = $("prox-sidetone-slider");
  slider.value = p.sidetone;
  slider.disabled = disabled;
  $("prox-sidetone-value").textContent = `${p.sidetone}`;
}

// ---------------------------------------------------------------- wiring

function render() {
  renderBanners();
  renderProfiles();
  renderBindingEditor();
  renderDevices();
  renderG502X();
  renderG915();
  renderProX();
}

$("btn-create").onclick = async () => {
  const name = prompt("New Profile name:");
  if (name) {
    try {
      await invoke("create_profile", { name });
    } catch (e) {
      banner(String(e));
    }
    await refresh();
  }
};
$("btn-add-binding").onclick = addBindingFromInput;
$("binding-input").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    addBindingFromInput();
  }
});
$("binding-profile").onchange = renderChips;

// DPI slider: push on release (the ~500 ms debounce covers the drag — the
// value that lands is the last one, the Core pushes immediately).
$("dpi-slider").addEventListener("change", () => {
  editOrToast("set_dpi", { dpi: Number($("dpi-slider").value) });
});
$("dpi-slider").addEventListener("input", () => {
  $("dpi-value").textContent = `${$("dpi-slider").value} DPI`;
});

// G915 brightness slider: push on release, same rule as the DPI slider.
$("g915-brightness-slider").addEventListener("change", () => {
  editOrToast("set_g915_brightness", { level: Number($("g915-brightness-slider").value) });
});
$("g915-brightness-slider").addEventListener("input", () => {
  $("g915-brightness-value").textContent = `${$("g915-brightness-slider").value}%`;
});

// PRO X sidetone slider: push on release (the echo confirms the write).
$("prox-sidetone-slider").addEventListener("change", () => {
  editOrToast("set_prox_sidetone", { level: Number($("prox-sidetone-slider").value) });
});
$("prox-sidetone-slider").addEventListener("input", () => {
  $("prox-sidetone-value").textContent = $("prox-sidetone-slider").value;
});

$("btn-add-macro").onclick = () => {
  const name = $("macro-name").value.trim();
  if (!name) return;
  invoke("add_macro", { name }).then(() => {
    $("macro-name").value = "";
    refresh();
  }).catch((e) => toast(String(e)));
};

refresh();
refreshSuggestions();
setInterval(refreshSuggestions, 5000);