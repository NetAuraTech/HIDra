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

function banner(text, kind = "") {
  const el = document.createElement("div");
  el.className = kind ? `banner ${kind}` : "banner";
  el.textContent = text;
  $("banners").appendChild(el);
}

// A dismissible banner (the competing-manager conflict state, spec §5:
// "dismissible orange banner at startup"). Returns the element so the caller
// can re-render it (the dismissal is per-run — a re-render after a state
// change brings it back, which is honest: the manager may still be running).
function dismissibleBanner(text, kind = "warn") {
  const el = document.createElement("div");
  el.className = `banner dismissible ${kind}`;
  const span = document.createElement("span");
  span.textContent = text;
  span.className = "banner-text";
  const close = document.createElement("button");
  close.type = "button";
  close.className = "banner-close";
  close.textContent = "×";
  close.title = "Dismiss";
  close.onclick = () => el.remove();
  el.appendChild(span);
  el.appendChild(close);
  $("banners").appendChild(el);
  return el;
}

// A copyable command block inside a banner (the missing-rights red banner:
// "the exact command to copy" — spec §6). Click-to-copy through the clipboard
// API with a textarea fallback (the webview may deny the async API).
function commandBanner(text, command, kind = "err") {
  const el = document.createElement("div");
  el.className = `banner ${kind}`;
  const span = document.createElement("span");
  span.textContent = text;
  el.appendChild(span);
  if (command) {
    const pre = document.createElement("code");
    pre.className = "banner-command";
    pre.textContent = command;
    const copy = document.createElement("button");
    copy.type = "button";
    copy.textContent = "Copy";
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(command);
        copy.textContent = "Copied";
      } catch {
        // The async clipboard was denied: select the command so the user can
        // copy it manually (nothing is silent).
        const range = document.createRange();
        range.selectNodeContents(pre);
        const sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(range);
        copy.textContent = "Selected";
      }
    };
    el.appendChild(pre);
    el.appendChild(copy);
  }
  $("banners").appendChild(el);
  return el;
}

// The render of the error/degradation banner set (ticket #22, spec §6 US
// 56–59): missing rights → red banner + the exact command; conflicting
// manager → dismissible orange banner; offline devices → banner (the tab's
// own greyed state carries the badge); missing extension → the Profiles-tab
// banner (rendered in the Profiles pane, not here).
function renderBanners() {
  $("banners").replaceChildren();
  if (!state.system.udev_rule) {
    commandBanner(
      "HIDra cannot reach the Logitech Devices without the udev rule — run the single sudo (then replug the Devices):",
      state.system.udev_fix,
      "err"
    );
  }
  for (const c of state.conflicts) {
    dismissibleBanner(
      `Conflict: ${c.name} is running (${c.process}) — stop it to let HIDra own the devices.`
    );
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
// nothing is silent — but no modal interrupts the user). The `ok` kind is
// the confirmation tint (the System tab's fix outcomes use it).
function toast(text, kind = "err") {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = text;
  $("toasts").appendChild(el);
  setTimeout(() => el.remove(), 5000);
}

// An edit that failed: toast + refresh (the next change retries the push —
// the Core records the failure in its write history either way, and the
// System tab's history table follows the next refresh).
async function editOrToast(cmd, args) {
  try {
    await invoke(cmd, args);
    await refresh();
  } catch (e) {
    toast(String(e));
    try {
      await refresh();
    } catch {
      // The refresh itself failed (Core unreachable): the "Core unreachable"
      // banner already carries that state — nothing is silent.
    }
  }
}

// ---------------------------------------------------------------- tabs

// Tab switching (the pane show/hide the CSS drives via [hidden]). The System
// tab (ticket #22) is the permanent checklist; the wizard is the first-launch
// face of the same steps.
const TABS = ["profiles", "g502x", "g915", "prox", "system"];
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
$("tab-system").onclick = () => showTab("system");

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

// ------------------------------------------------------ action / key catalog

// The frontend's key/code reference table (ticket #47) — ONE place, the
// display superset of the evdev code space the Mapping engine and the uinput
// reinjection speak: the same `EV_KEY` codes `hidra-core`'s `parse_key`
// accepts, and the wire format carries as decimal strings. The CLI parser
// (`crates/hidra-core/src/config/parse.rs`, `parse_key`) stays the
// wire-format authority with its small well-known-name set; this table is
// the display layer — a dropdown entry's VALUE is the wire format (the
// decimal evdev code, or the Macro id), the LABEL is what the user sees.
// Keep the two from drifting: extend this catalog first, then the parser's
// name set if the CLI should learn the same shortcut.
//
// v1 scope (ticket #47): the common set — mouse buttons, A–Z, 0–9, F1–F12,
// the modifiers, and the navigation/symbol keys. No media keys, no
// per-device availability filtering (the common set shows on every table).

// Mouse buttons (evdev `BTN_*` codes): the G502 X's five standards plus the
// DPI-shift button (BTN_TASK — the firmware button the Button-Spy learns on
// the Devices that have one).
const MOUSE_BUTTONS = [
  { code: 272, label: "Left click" },
  { code: 273, label: "Right click" },
  { code: 274, label: "Middle click" },
  { code: 275, label: "Back" },
  { code: 276, label: "Forward" },
  { code: 279, label: "DPI-shift" },
];

// Keyboard keys (evdev `KEY_*` codes), QWERTY layout — the common set.
const KEY_CODES = [
  // Letters.
  { code: 16, label: "Q" },
  { code: 17, label: "W" },
  { code: 18, label: "E" },
  { code: 19, label: "R" },
  { code: 20, label: "T" },
  { code: 21, label: "Y" },
  { code: 22, label: "U" },
  { code: 23, label: "I" },
  { code: 24, label: "O" },
  { code: 25, label: "P" },
  { code: 30, label: "A" },
  { code: 31, label: "S" },
  { code: 32, label: "D" },
  { code: 33, label: "F" },
  { code: 34, label: "G" },
  { code: 35, label: "H" },
  { code: 36, label: "J" },
  { code: 37, label: "K" },
  { code: 38, label: "L" },
  { code: 44, label: "Z" },
  { code: 45, label: "X" },
  { code: 46, label: "C" },
  { code: 47, label: "V" },
  { code: 48, label: "B" },
  { code: 49, label: "N" },
  { code: 50, label: "M" },
  // Digits.
  { code: 2, label: "1" },
  { code: 3, label: "2" },
  { code: 4, label: "3" },
  { code: 5, label: "4" },
  { code: 6, label: "5" },
  { code: 7, label: "6" },
  { code: 8, label: "7" },
  { code: 9, label: "8" },
  { code: 10, label: "9" },
  { code: 11, label: "0" },
  // Function keys.
  { code: 59, label: "F1" },
  { code: 60, label: "F2" },
  { code: 61, label: "F3" },
  { code: 62, label: "F4" },
  { code: 63, label: "F5" },
  { code: 64, label: "F6" },
  { code: 65, label: "F7" },
  { code: 66, label: "F8" },
  { code: 67, label: "F9" },
  { code: 68, label: "F10" },
  { code: 87, label: "F11" },
  { code: 88, label: "F12" },
  // Modifiers (the left variants are the common bindings; the right ones
  // are listed for completeness).
  { code: 42, label: "Shift" },
  { code: 54, label: "Right Shift" },
  { code: 29, label: "Ctrl" },
  { code: 97, label: "Right Ctrl" },
  { code: 56, label: "Alt" },
  { code: 100, label: "Right Alt" },
  { code: 125, label: "Super" },
  { code: 126, label: "Right Super" },
  // Whitespace + navigation.
  { code: 1, label: "Esc" },
  { code: 15, label: "Tab" },
  { code: 28, label: "Enter" },
  { code: 57, label: "Space" },
  { code: 14, label: "Backspace" },
  { code: 58, label: "Caps Lock" },
  { code: 110, label: "Insert" },
  { code: 111, label: "Delete" },
  { code: 102, label: "Home" },
  { code: 107, label: "End" },
  { code: 104, label: "Page Up" },
  { code: 109, label: "Page Down" },
  { code: 105, label: "Left" },
  { code: 106, label: "Right" },
  { code: 103, label: "Up" },
  { code: 108, label: "Down" },
  { code: 139, label: "Menu" },
  // Symbols (the punctuation a remap commonly binds).
  { code: 12, label: "-" },
  { code: 13, label: "=" },
  { code: 26, label: "[" },
  { code: 27, label: "]" },
  { code: 43, label: "\\" },
  { code: 39, label: ";" },
  { code: 40, label: "'" },
  { code: 41, label: "`" },
  { code: 51, label: "," },
  { code: 52, label: "." },
  { code: 53, label: "/" },
];

// The Action (kind) dropdown's entries: the wire-format kind + its label
// (ticket #47: "Action" wording, human-readable options — the bare
// "key" / "click" / "disable" words are gone).
const ACTION_KINDS = [
  ["key", "Key press"],
  ["click", "Click"],
  ["macro", "Macro"],
  ["none", "Disable"],
];

// The dropdown option list for an action kind (the VALUE is the wire
// format): mouse buttons for `click`, the key catalog for `key`, the active
// Profile's Macros for `macro` (the snapshot's macro list — Macros belong to
// the Profile, and every device's tables draw the same list).
function argEntries(kind, macros) {
  if (kind === "click") {
    return MOUSE_BUTTONS.map((b) => ({ value: String(b.code), label: b.label }));
  }
  if (kind === "macro") {
    // Sorted by id — the same order the Core's macro listing shows.
    return [...macros]
      .sort((a, b) => a.id.localeCompare(b.id))
      .map((m) => ({ value: m.id, label: m.id }));
  }
  return KEY_CODES.map((k) => ({ value: String(k.code), label: k.label }));
}

// The human-readable label of an evdev code (the catalog first; a code
// outside the common set keeps a numeric fallback — nothing renders blank).
function evdevLabel(code) {
  const hit =
    MOUSE_BUTTONS.find((b) => b.code === code) ||
    KEY_CODES.find((k) => k.code === code);
  return hit ? hit.label : `Code ${code}`;
}

// ---------------------------------------------------------------- G502 X tab

// The 5 known G502 X standard buttons (evdev codes) — the rows of the
// standard-button table. The UI edits the table; capture-to-bind itself stays
// with the `hidra capture` CLI (the daemon never runs a capture session).
// The labels come from the mouse-button catalog (ticket #47: one source of
// truth for code → label).
//
// `defaultAction` is the button's natural action when the user has not
// overridden it: an unmapped button passes through (the capture engine's
// `Pass`), so the editor defaults to the button's own click rather than
// "none" — "none" now means *disable* (the engine drops the event), an
// explicit choice, not the resting state.
const STANDARD_BUTTONS = [272, 273, 274, 275, 276].map((code) => ({
  code,
  label: evdevLabel(code),
  defaultAction: { kind: "click", arg: String(code) },
}));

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

// The action editor: an Action (kind) select + a dropdown of the kind's
// available entries — the G Hub experience (ticket #47). The same widget
// backs every remap table (standard, firmware, G-keys, standard keys).
// `defaultAction` is what the editor shows when the input has no explicit
// mapping (the standard table passes each button's natural click; the
// firmware table passes null — a firmware slot with no binding does
// nothing, so its unbound slot defaults to `disable`).
//
// The dropdown entries' VALUES are the wire format (a decimal evdev code for
// key/click, the Macro id for macro — the unchanged `MappingAction` model);
// the LABELS are display-only (the evdev catalog above). The arg dropdown is
// rebuilt when the Action changes, and an existing saved value outside the
// common catalog (a code typed on the CLI, a Macro no longer in the
// Profile) is kept as an extra option so the stored action round-trips
// visibly instead of being silently replaced.
function actionEditor(mapping, onSave, onClear, disabled, defaultAction) {
  const wrap = document.createElement("td");
  wrap.className = "action-cell";
  const kind = document.createElement("select");
  kind.className = "kind";
  kind.title = "Action";
  kind.setAttribute("aria-label", "Action");
  for (const [value, label] of ACTION_KINDS) {
    const opt = document.createElement("option");
    opt.value = value;
    opt.textContent = label;
    kind.appendChild(opt);
  }
  // No explicit mapping → the input's default action (or "none" when the
  // caller passed no default, e.g. an unbound firmware slot).
  const effective = mapping || defaultAction || { kind: "none", arg: "" };
  kind.value = effective.kind;
  kind.disabled = disabled;

  const arg = document.createElement("select");
  arg.className = "arg";
  arg.title = "Action argument";
  arg.setAttribute("aria-label", "Action argument");
  arg.disabled = disabled || kind.value === "none";

  // Fill the arg dropdown for `kind`, preserving `selected` when it is part
  // of the catalog; a value outside the catalog (a CLI-typed code, a Macro
  // no longer in the Profile) is appended as an extra entry, labelled
  // accessibly, so the stored action stays visible and round-trips.
  function fillArg(selected) {
    const entries = argEntries(kind.value, state.g502.macros);
    arg.replaceChildren();
    if (kind.value === "none") return; // disabled anyway — no options
    if (
      kind.value === "macro" &&
      entries.length === 0 &&
      (selected === "" || selected == null)
    ) {
      // No Macro in the active Profile yet: an explanatory placeholder
      // (disabled — the Set then lets the Core reject the empty id, so
      // nothing is silent) instead of a blank dropdown. A saved value
      // (a Macro no longer in the Profile) falls through to the extra
      // entry below instead.
      const opt = document.createElement("option");
      opt.value = "";
      opt.textContent = "No Macros yet — add one below";
      opt.disabled = true;
      arg.appendChild(opt);
      return;
    }
    let found = false;
    for (const e of entries) {
      const opt = document.createElement("option");
      opt.value = e.value;
      opt.textContent = e.label;
      if (!found && selected !== "" && e.value === selected) {
        opt.selected = true;
        found = true;
      }
      arg.appendChild(opt);
    }
    if (selected !== "" && !found) {
      const opt = document.createElement("option");
      opt.value = selected;
      opt.textContent = argLabel(selected, kind.value);
      opt.selected = true;
      arg.appendChild(opt);
    }
  }

  // The display label of a value the catalog does not know.
  function argLabel(value, kindValue) {
    if (kindValue === "macro") return `Macro ${value}`;
    return evdevLabel(Number(value));
  }

  fillArg(effective.arg);
  kind.onchange = () => {
    arg.disabled = disabled || kind.value === "none";
    // A fresh selection for the new kind (the old kind's value is
    // meaningless across kinds; "none" leaves the dropdown empty).
    fillArg("");
  };

  const save = document.createElement("button");
  save.type = "button";
  save.textContent = "Set";
  save.disabled = disabled;
  save.onclick = () => onSave(kind.value, arg.value);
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
    // The button's human-readable name (the catalog's label — no raw code,
    // ticket #47).
    label.textContent = btn.label;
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
    // The captured key's human-readable name (the evdev catalog — no raw
    // code, ticket #47).
    label.textContent = evdevLabel(mapping.input);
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

// The System tab + wizard's checklist actions (ticket #22): every fix the
// System tab's buttons run is one D-Bus call the Core executes (the wizard
// drives the SAME commands — one implementation, two faces). The udev fix
// is a user-run sudo (the Core is rootless, ADR-0006): the call returns the
// exact command, which the toast surfaces to copy.
async function systemFix(cmd, args = {}) {
  try {
    const outcome = await invoke(cmd, args);
    toast(`${outcome.status}: ${outcome.message}`, "ok");
    await refresh();
    return outcome;
  } catch (e) {
    toast(String(e));
    return null;
  }
}

// ---------------------------------------------------------------- System tab

// The checklist row shape: [label, ok, fixText, fixAction]. `fixAction` is
// null when the state is ✅ (no fix needed) or when the fix is a command the
// user runs (the udev sudo — the banner carries it; the row shows the
// command instead of a button).
function renderSystem() {
  const s = state.system;
  const list = $("system-checklist");
  list.replaceChildren();

  const rows = [
    {
      label: "udev rule",
      ok: s.udev_rule,
      detail: s.udev_rule
        ? "/etc/udev/rules.d/70-hidra.rules installed"
        : "rootless access needs the single sudo",
      fix: s.udev_rule ? null : { text: "Show the command", run: null },
    },
    {
      label: "GNOME extension",
      ok: s.extension_installed && s.extension_reachable,
      detail: !s.extension_installed
        ? `not installed (bundled v${s.extension_version})`
        : s.extension_reachable
          ? `v${s.extension_version} — per-app switching is live`
          : `v${s.extension_version} installed — not reachable in the running Shell (one-time Shell restart)`,
      fix:
        s.extension_installed && s.extension_reachable
          ? null
          : { text: "Install", run: () => systemFix("fix_extension") },
    },
    {
      label: "linger",
      ok: s.linger,
      detail: s.linger
        ? "enabled — the Core survives logoff"
        : "disabled — the Core stops at logoff",
      fix: s.linger
        ? { text: "Disable", run: () => systemFix("set_linger", { enable: false }) }
        : { text: "Enable", run: () => systemFix("set_linger", { enable: true }) },
    },
    {
      label: "conflict",
      ok: !s.conflict,
      detail: s.conflict
        ? "a competing HID++ manager is running — stop it to let HIDra own the devices"
        : "no competing manager running",
      fix: null, // the remedy is stopping the other manager (not a HIDra action)
    },
  ];

  for (const row of rows) {
    const li = document.createElement("li");
    const badge = document.createElement("span");
    badge.className = row.ok ? "check ok" : "check warn";
    badge.textContent = row.ok ? "✅" : "⚠️";
    li.appendChild(badge);
    const name = document.createElement("strong");
    name.textContent = row.label;
    li.appendChild(name);
    const detail = document.createElement("span");
    detail.className = "hint";
    detail.textContent = row.detail;
    li.appendChild(detail);
    if (row.fix) {
      if (row.fix.run) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.textContent = row.fix.text;
        btn.onclick = row.fix.run;
        li.appendChild(btn);
      } else {
        // The udev fix: the exact command to copy (the red banner carries
        // it too — this is the System tab's repeatable face).
        const code = document.createElement("code");
        code.className = "banner-command";
        code.textContent = s.udev_fix;
        li.appendChild(code);
      }
    }
    list.appendChild(li);
  }

  renderHistory();
  renderSystemDevices();
}

// The write history (ticket #22): device, feature, result, time — newest
// first (the last attempt is the one the user cares about).
function renderHistory() {
  const tbody = $("history-table").querySelector("tbody");
  tbody.replaceChildren();
  const entries = [...state.write_history].reverse().slice(0, 50);
  if (entries.length === 0) {
    const tr = document.createElement("tr");
    const td = document.createElement("td");
    td.colSpan = 4;
    td.className = "hint";
    td.textContent = "No writes yet — the history fills as Profiles activate and edits push.";
    tr.appendChild(td);
    tbody.appendChild(tr);
    return;
  }
  for (const e of entries) {
    const tr = document.createElement("tr");
    const time = document.createElement("td");
    time.textContent = new Date(e.at_ms).toLocaleTimeString();
    tr.appendChild(time);
    const kind = document.createElement("td");
    kind.textContent = `${e.kind}${e.serial ? ` (${e.serial})` : ""}`;
    tr.appendChild(kind);
    const feature = document.createElement("td");
    feature.textContent = `0x${e.feature.toString(16).padStart(4, "0").toUpperCase()}`;
    tr.appendChild(feature);
    const result = document.createElement("td");
    result.textContent = e.result;
    if (e.result !== "ok") result.className = "result-failed";
    tr.appendChild(result);
    tbody.appendChild(tr);
  }
}

// The device info (ticket #22): serial, firmware, live Channel, receiver —
// the facts the System tab shows per Device (the detection report's shape).
function renderSystemDevices() {
  const list = $("system-devices");
  list.replaceChildren();
  if (state.devices.length === 0) {
    const li = document.createElement("li");
    li.className = "hint";
    li.textContent = "No Devices present (or none seen yet — the Core scans every 30 s).";
    list.appendChild(li);
    return;
  }
  for (const d of state.devices) {
    const li = document.createElement("li");
    const kind = document.createElement("strong");
    kind.textContent = d.kind;
    li.appendChild(kind);
    const info = document.createElement("span");
    info.className = "hint";
    info.textContent = [
      d.serial ? `serial ${d.serial}` : "serial unknown",
      d.firmware ? `firmware ${d.firmware}` : "firmware unknown",
      d.channel ? `Channel ${d.channel}` : null,
      d.receiver ? `receiver ${d.receiver}` : null,
      d.online ? (d.battery ? `battery ${d.battery}` : "battery unknown") : "offline",
    ]
      .filter(Boolean)
      .join(" · ");
    li.appendChild(info);
    list.appendChild(li);
  }
}

// ---------------------------------------------------------------- wizard

// The onboarding wizard (ticket #22, first launch only, ~1 min): 4 steps —
// (1) device detection, (2) udev rule (the single sudo), (3) GNOME extension
// auto-install (warns: one-time Shell restart), (4) linger (default on,
// checkable off). Every step is repeatable from the System tab — the wizard
// is the first-launch face, not the only entry point.
//
// The wizard runs over the SAME Core D-Bus operations the System tab uses
// (one implementation, two faces): every step's action is a `systemFix`
// call; no status logic is duplicated here.
const WIZARD_STEPS = ["detect", "udev", "extension", "linger"];
let wizardStep = 0;
let wizardLingerOn = true; // step 4's default-on checkbox (checkable off)

function wizardFirstLaunch() {
  // First launch = the checklist is not yet set up (the udev rule missing —
  // the fresh-install case). Once set up, the wizard never re-appears; the
  // System tab is the permanent entry point.
  return !state.system.udev_rule;
}

function showWizard() {
  wizardStep = 0;
  wizardLingerOn = true;
  $("wizard").hidden = false;
  renderWizard();
}

function hideWizard() {
  $("wizard").hidden = true;
  // Remember the pass (the wizard is first-launch only): a completed /
  // skipped wizard does not reappear this run.
  localStorage.setItem("hidra-wizard-done", "1");
}

function renderWizard() {
  const step = WIZARD_STEPS[wizardStep];
  $("wizard-step").textContent = `Step ${wizardStep + 1} of ${WIZARD_STEPS.length}`;
  $("wizard-back").disabled = wizardStep === 0;
  $("wizard-next").textContent =
    wizardStep === WIZARD_STEPS.length - 1 ? "Finish" : "Next";
  const body = $("wizard-body");
  body.replaceChildren();

  if (step === "detect") {
    $("wizard-title").textContent = "Devices detected";
    const hint = document.createElement("p");
    hint.className = "hint";
    hint.textContent =
      "HIDra manages these Logitech Devices (live Channel + battery read on each):";
    body.appendChild(hint);
    const ul = document.createElement("ul");
    ul.className = "sysdevices";
    if (state.devices.length === 0) {
      const li = document.createElement("li");
      li.className = "hint";
      li.textContent =
        "No Devices detected yet — plug them in (the Core scans every 30 s). You can continue; the System tab shows the state.";
      ul.appendChild(li);
    }
    for (const d of state.devices) {
      const li = document.createElement("li");
      const kind = document.createElement("strong");
      kind.textContent = d.kind;
      li.appendChild(kind);
      const info = document.createElement("span");
      info.className = "hint";
      info.textContent = [
        d.serial ? `serial ${d.serial}` : "serial unknown",
        d.online ? (d.battery ? `battery ${d.battery}` : "battery unknown") : "offline",
      ]
        .filter(Boolean)
        .join(" · ");
      li.appendChild(info);
      ul.appendChild(li);
    }
    body.appendChild(ul);
  } else if (step === "udev") {
    $("wizard-title").textContent = "Install the udev rule (the single sudo)";
    const hint = document.createElement("p");
    hint.className = "hint";
    hint.textContent = state.system.udev_rule
      ? "The udev rule is already installed — nothing to do here."
      : "HIDra needs read/write access to the Logitech Devices. This is the ONE sudo of the whole setup (rootless afterwards — no groups, no setuid):";
    body.appendChild(hint);
    if (!state.system.udev_rule) {
      const pre = document.createElement("code");
      pre.className = "banner-command";
      pre.textContent = state.system.udev_fix;
      body.appendChild(pre);
      const copy = document.createElement("button");
      copy.type = "button";
      copy.textContent = "Copy";
      copy.onclick = async () => {
        try {
          await navigator.clipboard.writeText(state.system.udev_fix);
          copy.textContent = "Copied";
        } catch {
          const range = document.createRange();
          range.selectNodeContents(pre);
          const sel = window.getSelection();
          sel.removeAllRanges();
          sel.addRange(range);
          copy.textContent = "Selected";
        }
      };
      body.appendChild(copy);
      const run = document.createElement("button");
      run.type = "button";
      run.textContent = "I ran it — check again";
      run.onclick = async () => {
        // Re-probe through the same D-Bus call the System tab uses.
        await refresh();
        if (state.system.udev_rule) {
          toast("udev rule installed — Devices need a replug to get their ACLs", "ok");
          renderWizard();
        } else {
          toast("The rule is not installed yet — run the command above, then continue.");
        }
      };
      body.appendChild(run);
    }
  } else if (step === "extension") {
    $("wizard-title").textContent = "GNOME extension (per-app switching)";
    const hint = document.createElement("p");
    hint.className = "hint";
    hint.textContent = state.system.extension_installed
      ? state.system.extension_reachable
        ? "The extension is installed and live — per-app switching works."
        : "The extension is installed but not reachable in the running Shell. Re-install to re-enable it — a ONE-TIME Shell restart (log out / log in) is required afterwards."
      : "Per-app switching (profiles follow the focused app) needs the bundled GNOME extension. Installing it is one click; a fresh install needs a ONE-TIME Shell restart (log out / log in on Wayland) before it loads.";
    body.appendChild(hint);
    const install = document.createElement("button");
    install.type = "button";
    install.textContent = state.system.extension_installed
      ? "Re-install the extension"
      : "Install the extension";
    install.onclick = async () => {
      const outcome = await systemFix("fix_extension");
      if (outcome && outcome.status === "installed") {
        // The one-time Shell restart warning (spec §7) — surfaced here and
        // in the System tab's badge detail.
        toast("Extension installed — a ONE-TIME GNOME Shell restart is required (log out / log in).", "ok");
      }
      renderWizard();
    };
    body.appendChild(install);
  } else if (step === "linger") {
    $("wizard-title").textContent = "Keep HIDra alive after logoff (linger)";
    const hint = document.createElement("p");
    hint.className = "hint";
    hint.textContent =
      "Linger lets the Core keep running after you log out (and headless). It is ON by default — untick to leave it off (the System tab can toggle it later).";
    body.appendChild(hint);
    const label = document.createElement("label");
    label.className = "row";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = wizardLingerOn;
    box.onchange = () => {
      wizardLingerOn = box.checked;
    };
    const text = document.createElement("span");
    text.textContent = "Enable linger (loginctl enable-linger)";
    label.appendChild(box);
    label.appendChild(text);
    body.appendChild(label);
    if (state.system.linger) {
      const note = document.createElement("p");
      note.className = "hint";
      note.textContent = "Linger is already enabled for this user.";
      body.appendChild(note);
    }
  }
}

$("wizard-next").onclick = async () => {
  const step = WIZARD_STEPS[wizardStep];
  if (step === "linger") {
    // The last step: apply the linger choice (default on, checkable off)
    // through the same D-Bus call the System tab uses.
    if (wizardLingerOn !== state.system.linger) {
      await systemFix("set_linger", { enable: wizardLingerOn });
    }
    hideWizard();
    return;
  }
  wizardStep += 1;
  renderWizard();
};

$("wizard-back").onclick = () => {
  if (wizardStep > 0) {
    wizardStep -= 1;
    renderWizard();
  }
};

$("wizard-skip").onclick = () => hideWizard();

// ---------------------------------------------------------------- wiring

function render() {
  renderBanners();
  renderProfiles();
  renderBindingEditor();
  renderDevices();
  renderG502X();
  renderG915();
  renderProX();
  renderSystem();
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

// Boot: the first snapshot, then the wizard if this is a first launch (the
// checklist not yet set up) and the user has not dismissed it this run.
refresh().then(() => {
  if (wizardFirstLaunch() && !localStorage.getItem("hidra-wizard-done")) {
    showWizard();
  }
});
refreshSuggestions();
setInterval(refreshSuggestions, 5000);