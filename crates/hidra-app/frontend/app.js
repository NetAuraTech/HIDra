// HIDra UI — plain JS over the Tauri commands (no bundler; spec §6 / r1-C §7).
//
// The UI is a pure D-Bus client of the Core: every read is `invoke("snapshot")`
// and every edit is one command call the Core persists and pushes (ADR-0004).
// Binding edits land with a ~500 ms debounce — no Apply button (central rule,
// spec §6 / G2).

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

// ---------------------------------------------------------------- wiring

function render() {
  renderBanners();
  renderProfiles();
  renderBindingEditor();
  renderDevices();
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

refresh();
refreshSuggestions();
setInterval(refreshSuggestions, 5000);
