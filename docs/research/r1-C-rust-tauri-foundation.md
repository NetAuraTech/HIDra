# R1 — Volet C : socle Rust/Tauri (crates + Tauri 2 sur Ubuntu 26.04)

> Recherche « R1 — Core: Logitech UBS protocol, rootless Linux access, and Rust/Tauri foundation »,
> carte wayfinder HIDra (repo `NetAuraTech/HIDra`). **Volet C uniquement** : piste de crates Rust +
> réutilisation du protocole HID++ + socle Tauri 2 sur Ubuntu 26.04 LTS (Wayland/GNOME, PipeWire),
> rootless (pas de root requis au runtime).
>
> Date : 2026-11-30. Méthode : API publique crates.io (`/api/v1/crates/…` + `/versions`), docs.rs,
> sources locales du repo (`OpenLogi/` = projet de référence Rust complet, `Solaar/` = référence
> Python), sources npm/registry, packages.ubuntu.com / Launchpad pour 26.04 « Resolute », et les
> artefacts déjà téléchargés dans `/tmp/opencode/` (sources vérifiées de `tauri-2.13.0`,
> `webkit2gtk-sys-3.0.0`, `tauri-plugin-autostart-2.7.0`). Chaque affirmation est citée.
> `⚠️` = incertain ou contradictoire. `GAP` = indécidable avec les sources disponibles.
>
> **Croisement OpenLogi.** `OpenLogi/Cargo.toml` + `OpenLogi/Cargo.lock` sont la source n°1 de la
> stack qui *fonctionne déjà* sur ces devices. C'est croisé ci-dessous ; les écarts entre la version
> pinned par OpenLogi et la version stable actuelle de crates.io sont signalés.

---

## 0. Toolchain Rust cible

- Rust stable actuel : **1.100.1** (publié 2026-11-25 ; manifest `date = 2026-11-27`,
  `[pkg.rust] version = 1.100.1 (20ddd0171 2026-11-25)`) —
  [channel-rust-stable.toml](https://static.rust-lang.org/dist/channel-rust-stable.toml).
- **Recommandation : Rust stable `1.100.x` via `rustup`** (`curl … sh.rustup.rs | sh`, page
  [Prerequisites → Rust](https://tauri.app/start/prerequisites/)). `rustc`/`cargo` ne sont pas encore
  installés sur la machine ; phase build.
- Référence projet : OpenLogi cible `channel = "stable"` (`OpenLogi/rust-toolchain.toml`) avec
  `rust-version = "1.99"` en workspace (`OpenLogi/Cargo.toml`) — c.-à-d. « suivre le stable courant
  plutôt qu'un floor figé ». Sur 1.100.1, c'est donc respecté.
- Contraintes MSRV relevées (champ `rust-version` de la version courante sur crates.io, 2026-11-30) :
  - `tauri` 2.13.0 → **1.92** ; `webkit2gtk-sys` 3.0.0 → **1.92** (Cargo.toml local, `rust-version`) ;
    `tauri-plugin-autostart` 2.7.0 → 1.90 ; `tauri-plugin-single-instance`/`global-shortcut` → 1.90–1.95.
  - `zbus` 6.5.0 → **1.89** ; `zbus_systemd` 0.26201.0 → 1.89 ; `tokio` 1.54.1 → 1.85 ;
    `wayland-protocols` 0.32.13 → 1.86 ; `ksni` 0.3.8 → 1.80 ; `atspi` 0.30.0 → 1.77.2 ;
    `wayland-client`/`wayland-protocols-wlr`/`x11rb` → 1.71/1.71/1.68 ; `evdev` 0.13.2 → 1.64.
  - → Le plafond est **1.92** (tauri 2.13.0 + webkit2gtk-sys 3.0.0). 1.100.1 le couvre largement ;
    rien n'impose de descendre sous.

---

## 1. Tableau de synthèse des crates

> Versions = `max_stable_version` sur crates.io au 2026-11-30 (API `/crates/{name}`), sauf mention.
> « Maturité » = downloads totaux / 90 j + cadence de release + mainteneur. « Croisement OpenLogi » =
> ce que `OpenLogi/Cargo.{toml,lock}` utilise réellement (source du repo).

### 1.1 Cœur (démon headless)

| Crate | Rôle HIDra | Version stable | Maturité (état / adoption) | Limites connues | Croisement OpenLogi | Source |
|---|---|---|---|---|---|---|
| **async-hid** | Accès HID raw (UBS), async, pure Rust (backend Linux = `hidraw` direct) | **0.5.3** (2026-06-11) | Actif (0.4.x 2025, 0.5.x févr.→juin 2026) ; 70 k tl totaux, ~24 k/90 j ; [sidit77/async-hid](https://github.com/sidit77/async-hid) | `enumerate`/`open` **bloquants** sous Linux (docs) ; `read`/`write` asynchrones ; **~70 k tl = adoption faible** (niche) ; risque d'exclusivité `hidraw` (un seul client `O_RDWR` à la fois) | **Fork** : `openlogi-async-hid` **0.5.3-openlogi.1** (2026-08-24, [AprilNEA/async-hid](https://github.com/AprilNEA/async-hid), « OpenLogi-maintained »), version *pré-release* (`max` = 0.5.3-openlogi.1, pas de `max_stable`). Pinned via `async-hid = { package = "openlogi-async-hid", version = "=0.5.3-openlogi.1" }` (`OpenLogi/Cargo.toml:50`) | [crates.io](https://crates.io/crates/async-hid) ; [fork](https://crates.io/crates/openlogi-async-hid) |
| **hidapi** | Alt. accès HID raw, wrapper C (backends hidraw + libusb) | **2.6.7** (2026-08-27) | Mûr (2016→2026, 2.6.x de 2024→2026) ; **11 M tl totaux, ~2,6 M/90 j** ; [ruabmbua/hidapi-rs](https://github.com/ruabmbua/hidapi-rs) | API **synchrone** (bloquante) ; backend `hidraw` : « will only communicate with devices which have hidraw nodes … Keyboards, mice, and some other devices which are blacklisted from having hidraw nodes will not work » (README libusb/hidapi) ; nécessite lib C `libhidapi` + règle udev non-root (README : « you will need to install an udev rule file … for unprivileged users ») | Non utilisé par OpenLogi (OpenLogi = `async-hid`) | [crates.io](https://crates.io/crates/hidapi) ; [README hidapi](https://github.com/libusb/hidapi/blob/master/README.md) |
| **evdev** | Création de devices virtuels **uinput** + lecture evdev (grab + réinjection) | **0.13.2** (2025-09-15) | Actif (0.13.x 2025) ; **2,69 M tl totaux, ~1,08 M/90 j** ; [cmr/evdev](https://github.com/cmr/evdev) (maint. coolreader18) | « re-implementation of `libevdev` in rust » → **aucune dépendance C** ; limites README : pas d'abstraction gamepad, « nor is one planned » ; écrit uinput = accès en écriture à `/dev/uinput` (droit requis, §5) | **Utilisé** : `evdev = "0.13"` workspace (`OpenLogi/Cargo.toml:85`) ; `0.13.2` dans le lock ; importé par `openlogi-hook` (evdev+uinput) et `openlogi-inject` (uinput) | [crates.io](https://crates.io/crates/evdev) ; [README](https://crates.io/api/v1/crates/evdev/0.13.2/readme) |
| **udev** | Monitoring hotplug devices (apparition/disparition) | **0.9.3** (2025-01-23) | Actif (0.9.x 2024–2025, maintenu Smithay/Drakulix) ; **8,27 M tl, ~2,1 M/90 j** ; [Smithay/udev-rs](https://github.com/Smithay/udev-rs) | Binding à **libudev** (lib C systemd, ABI stable) ; dépend `libudev-sys` ; nécessite `libudev-dev` au build | **Non utilisé par OpenLogi** (pas de `udev`/`libudev-sys` dans `OpenLogi/Cargo.lock`) : OpenLogi s'appuie sur `async-hid::HidBackend::watch()` (`crates/openlogi-hid/src/transport.rs:328`) et sur la re-probe directe des fichiers de device (crate `openlogi-permissions`) | [crates.io](https://crates.io/crates/udev) |
| **libudev-sys** | FFI libudev (dépendance de `udev`) | 0.1.4 (2018) | Dormant mais stable (thin FFI) ; 25 M tl totaux | Aucune API nouvelle depuis 2018 ; risque faible (lib C systemd stable) — même profil que la plupart des `-sys` | Non utilisé par OpenLogi | [crates.io](https://crates.io/crates/libudev-sys) |
| **zbus** | D-Bus : interface du démon + **activation à la demande** (`start_service_by_name`) + activation UI | **6.5.0** (2026-11-20) | Très actif (réleases quasi hebdo 6.0→6.5 oct.–nov. 2026) ; **124,8 M tl totaux, ~47 M/90 j** ; [z-galaxy/zbus](https://github.com/z-galaxy/zbus) | Pure Rust (pas de lib C dbus) ; MSRV 1.89 ; breaking changes entre 5→6 (surveiller) | **Utilisé en `zbus = "5"`** (lock : 5.13.2) dans `openlogi-hook`/`openlogi-inject`/`openlogi-agent` (tous Linux) — OpenLogi est sur la série 5, la stable actuelle est 6. Pinner en `6` pour HIDra | [crates.io](https://crates.io/crates/zbus) ; [docs.rs](https://docs.rs/zbus/latest/zbus/) |
| **zbus_systemd** | Piloter le manager systemd **user** via D-Bus, pure Rust (auto `enable`/`start` de l'unit) | **0.26201.0** (2026-10-21) | Actif (versions calées sur systemd 26x) ; 2 M tl ; [lucab/zbus_systemd](https://github.com/lucab/zbus_systemd) | Numérotation calée sur systemd (pas semver classique) ; dépend `zbus ^6` | Non utilisé par OpenLogi (OpenLogi gère le user unit en shell/packaging, voir `packaging/linux/systemd/`) | [crates.io](https://crates.io/crates/zbus_systemd) |
| **systemd** | sd-bus/sd-daemon/sd-journal (binding **libsystemd**/libelogind) | **0.11.1** (2026-10-28) | Actif (0.11.x oct. 2026) ; 6,8 M tl ; [codyps/rust-systemd](https://github.com/codyps/rust-systemd) | **LGPL-2.1-or-later WITH GCC-exception-2.0** (à mentionner) ; nécessite `libsystemd-dev` au build ; recouvre partiellement `zbus_systemd` | Non utilisé par OpenLogi (OpenLogi = `zbus`) | [crates.io](https://crates.io/crates/systemd) |
| **wayland-client** | Client Wayland (protocoles focus/fenêtres) | **0.31.15** (2026-07-22) | Actif (smithay/wayland-rs, 0.31.x) ; **97 M tl, ~35 M/90 j** | — | **Utilisé** (`wayland-client = "0.31"`, lock 0.31.14) par `openlogi-hook` (foreground wlr) | [crates.io](https://crates.io/crates/wayland-client) |
| **wayland-protocols** | Protocoles Wayland core/staging (dont `xdg-activation-v1`, `ext-foreign-toplevel-list`) | **0.32.13** (2026-06-19) | Actif (0.32.x 2025–2026) ; **104 M tl, ~36 M/90 j** | Protocoles `staging`/`unstable` = sans garantie de compat | **Utilisé** (lock 0.32.12) via la stack GPUI (`gpui-pre-linux`) | [crates.io](https://crates.io/crates/wayland-protocols) |
| **wayland-protocols-wlr** | Protocoles **wlroots** générés, dont `wlr-foreign-toplevel-management` (événement `state`/`activated` = focus) | **0.3.12** (2026-03-31) | Actif (smithay/wayland-rs) ; **78 M tl, ~32 M/90 j** | ⚠️ **C'est dans ce crate séparé** (pas dans `wayland-protocols`) que vit `wlr-foreign-toplevel-management` ; non offert par Mutter/KWin | **Utilisé** : `wayland-protocols-wlr = { version = "0.3", features = ["client"] }` (`openlogi-hook`), lock 0.3.12 — c'est exactement le backend focus wlroots d'OpenLogi (§3.6) | [crates.io](https://crates.io/crates/wayland-protocols-wlr) |
| **x11rb** | Focus/WM sur X11/XWayland (fallback partout) + `randr` | **0.14.0** (2026-07-16) | Actif (psychon/x11rb) ; **98 M tl, ~40 M/90 j** | — | **Utilisé** en `x11rb = { version = "0.13", features = ["randr"] }` (lock 0.13.2) par `openlogi-hook` (backend X11 focus) | [crates.io](https://crates.io/crates/x11rb) |
| **atspi** | Fallback « focus » GNOME via **AT-SPI2** (D-Bus, zbus-based) — *option*, pas le choix OpenLogi | **0.30.0** (2026-05-06) | Actif (odilia-app) ; **22 M tl, ~10 M/90 j** ; MSRV 1.77.2 | AT-SPI désactivable par l'utilisateur (accessibilité GNOME) ; ⚠️ **OpenLogi ne l'utilise PAS pour le focus** (code : « AT-SPI remains a future fallback ») ; dans le lock OpenLogi il n'arrive que comme dépto de `accesskit_unix` (pile GPUI/accessibilité), pas comme focus | Alternative, pas la référence | [crates.io](https://crates.io/crates/atspi) |
| **tokio** | Runtime async du cœur | **1.54.1** (2026-10-21) | Très mûr (2016→) ; **1,27 G tl** | MSRV 1.85 | **Utilisé** (`tokio = { version = "1", features = [...] }`) | [crates.io](https://crates.io/crates/tokio) |

### 1.2 UI (Tauri 2)

| Crate | Rôle HIDra | Version stable | Maturité | Limites connues | Croisement OpenLogi | Source |
|---|---|---|---|---|---|---|
| **tauri** | Coque UI desktop (webview) | **2.13.0** (2026-11-28) | Actif ; **Tauri 3 en alpha** (`3.0.0-alpha.6`, 2026-11-06) — à éviter ; 49 M tl, ~21 M/90 j | MSRV **1.92** ; `feature tray-icon` **hors defaults** ; pile webkit2gtk-4.1 (GTK3) + gtk 0.19 (voir §4) | Non applicable (OpenLogi = GPUI, pas Tauri) | [crates.io](https://crates.io/crates/tauri) ; [releases](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) |
| **tauri-plugin-autostart** | Autostart (Linux : `.desktop` XDG) | **2.7.0** (2026-10-01) | Actif ; 7,75 M tl | Dépend de **`auto-launch` 0.6** → sous Linux = `~/.config/autostart/<app>.desktop` (défaut), **pas un service** (pas de `Restart=`) ; le mode systemd existe dans `auto-launch` mais **n'est pas exposé** par le plugin (voir §5.1) | Non applicable | [crates.io](https://crates.io/crates/tauri-plugin-autostart) ; source locale `autostart-lib.rs` |
| **tauri-plugin-single-instance** | Instance unique ; **Linux = nom D-Bus** (zbus) | **2.5.5** (2026-10-28) | Actif ; 14 M tl | Revendique le nom D-Bus `<identifier>.SingleInstance` + interface `org.SingleInstance.DBus` (⚠️ doc dit `org.<identifier>…`, source v2 non — voir §5.3) ; **aucune API JS → pas de capability** | Non applicable | [crates.io](https://crates.io/crates/tauri-plugin-single-instance) |
| **tauri-plugin-global-shortcut** | Raccourcis globaux | **2.4.1** (2026-10-14) | Actif ; 6,2 M tl | ⚠️ Dépend **`global-hotkey` 0.10.0** (2026-11-09) dont README indique **« Linux (X11 Only) »** → inopérant sur Wayland pur | Non applicable | [crates.io](https://crates.io/crates/tauri-plugin-global-shortcut) ; [global-hotkey](https://crates.io/crates/global-hotkey) |
| wry / tao / muda / tray-icon | Sous-couches webview/fenêtre/menu/tray (transitifs de `tauri`) | wry **0.58.2** / tao **0.38.0** / muda **0.22.0** / tray-icon **0.27.0** (2026-11-25, MSRV 1.92) | Activissimes (tauri-apps), 49–57 M tl chacun | `tray-icon` 0.27 = la feature **`libappindicator`** par défaut ; Tauri 2.13 ajoute `linux-ksni` (§5.2) | Non applicable | [Cargo.lock tauri-2.13.0](/tmp/opencode/tauri-2.13.0/Cargo.lock) ; [releases 2.13.0](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) |
| **ksni** | Alt. tray Linux via **StatusNotifierItem** (D-Bus) — activé par la feature `linux-ksni` de Tauri 2.13 | **0.3.8** (2026-11-26, MSRV 1.80) | Actif ; 2,76 M tl, ~1,4 M/90 j | **Nouveau dans Tauri 2.13.0** : « enables `TrayIconEvent::Click` for left and middle clicks and tooltips on Linux » (release notes) | Non applicable | [crates.io](https://crates.io/crates/ksni) ; [release 2.13.0](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) |
| webkit2gtk / webkit2gtk-sys | WebView (Rust) | **3.0.0** (2026-11-19) | Actif (tauri-apps/webkit2gtk-rs) ; 38 M tl | Le crate `webkit2gtk` 3.0.0 est la **famille 4.1** (GTK3) : `webkit2gtk-sys` 3.0.0 cherche via pkg-config la lib C **`webkit2gtk-4.1`** (métadonnées `system-deps`, version min 2.4, features v2_6→v2_40 — source locale `/tmp/opencode/webkit2gtk-sys-3.0.0/Cargo.toml`) ; **ce n'est pas** `webkitgtk-6.0` (GTK4) | Non applicable | [source locale](/tmp/opencode/webkit2gtk-sys-3.0.0/Cargo.toml) ; [blog mcatanzaro](https://blogs.gnome.org/mcatanzaro/2025/04/28/webkitgtk-api-versions/) |

### 1.3 Crates à éviter (et alternative)

| Crate | Pourquoi l'éviter | Alternative | Source |
|---|---|---|---|
| `uinput` 0.1.3 + `uinput-sys` 0.1.7 (meh/rust-uinput) | Dormants depuis **2018** (0.1.3 2018-01-29, 0.1.7 2018-04-02) | module `uinput` de **`evdev`** (« also provides functionality for interacting with uinput ») | [crates.io](https://crates.io/crates/uinput) |
| `hidraw` 0.0.7 (gm666q) | **GPL-2.0-only** + inactif (dern. 2023-03-19, ~10 k tl) | `async-hid` (pure Rust, hidraw direct) ou `hidapi` | [crates.io](https://crates.io/crates/hidraw) |
| `hid` 0.4.1 (meh/rust-hid) | Mort (dern. 2017-11-08, ~22 k tl) | `async-hid` / `hidapi` | [crates.io](https://crates.io/crates/hid) |
| `uinput-tokio` 0.1.36 (keyboard-mapping) | Niche : ~8 k tl, dern. 2024-04-08 ; pas « interdit » mais sous-mature | `evdev` (uinput sync) + son runtime | [crates.io](https://crates.io/crates/uinput-tokio) |
| `evdev-rs` 0.6.3 (ndesh26) | **Binding C libevdev** (reduit l'auto-contenu) ; redondant avec `evdev` pure Rust | garder `evdev` | [crates.io](https://crates.io/crates/evdev-rs) |
| `input` 0.10.0 (Drakulix/input.rs) | Mauvaise couche : c'est **libinput** (gestionnaire), qui *masque* les devices HID bruts | `async-hid` / `hidapi` | [crates.io](https://crates.io/crates/input) |
| `sd-bus` (crate) | **N'existe pas sur crates.io** (lib C systemd) | `zbus` (recommandé, pure Rust) ou crate `systemd` (binding libsystemd) | API crates.io (404) |

> **Note IPC** : OpenLogi relie agent↔GUI via **tarpc 0.38 + interprocess 2.4** (socket local,
> bincode, wire format append-only versionné) — `OpenLogi/Cargo.toml:51-56`,
> `OpenLogi/crates/openlogi-ipc/AGENTS.md`. Ce n'est **pas** de la D-Bus. Le besoin HIDra est
> l'**activation D-Bus** du démon (ticket : « D-Bus (activation UI) »), donc le chemin `zbus`
> (§3.4) est le bon ; le pattern tarpc/interprocess d'OpenLogi reste une bonne référence
> d'architecture « agent headless ↔ clients UI » si on veut un canal RPC dédié en plus de la D-Bus.

---

## 2. Protocole HID++ en Rust (réutilisation)

> Le *protocole lui-même* (framing report **0x10** court / **0x11** long, feature set, root ping,
> registres, pairing, transports) est traité en **volet A** — voir
> [`docs/research/r1-A-ubs-protocol.md`](./r1-A-ubs-protocol.md) (§ 0.1 « Cadres à implémenter » :
> « Report **0x10** court (7 octets, 3 params) et **0x11** long (20 octets, 16 params) ; … »).
> Ici : uniquement **quelle surface Rust réutiliser** et **sur quelle version**, croisé OpenLogi.

### 2.1 Quelle crate réutiliser

Trois options, vérifiées sur crates.io au 2026-11-30 :

| Option | Statut crates.io | Détail / source |
|---|---|---|
| **`openlogi-hidpp`** (hard fork 0BSD) | **0.9.0 publié** (2026-06-01, maj 2026-11-03, repo [AprilNEA/OpenLogi](https://github.com/AprilNEA/OpenLogi), 4 063 tl, ~1 821/90 j) | « OpenLogi's hard fork of the `hidpp` crate (Logitech HID++ protocol) ». **Publique et maintenue.** Lib name interne `hidpp`. |
| `hidpp` (upstream, lus/logy) | **0.1.0 / 0.2.0 uniquement** (2025-05-10/15) — **le v0.3.0 n'est PAS publié** | Le fork OpenLogi est basé sur *upstream v0.3.0* (commit `135c560`, 2025-12-26, 0BSD) per le header de `OpenLogi/crates/openlogi-hidpp/Cargo.toml:1-2`, mais cette **v0.3.0 n'existe pas sur crates.io** (versions = 0.2.0, 0.1.0 seulement). Donc l'upstream publié est en retard du fork. |
| Fork local / vendor | — | OpenLogi consomme son fork par **path** (`hidpp = { package = "openlogi-hidpp", path = "crates/openlogi-hidpp", version = "0.9.0" }`, `OpenLogi/Cargo.toml:47`) ; c'est aussi une option si HIDra doit diverger. |

**Recommandation** : dépendre de **`openlogi-hidpp` 0.9.0** (publié, 0BSD, maintenu, = exactement
la surface qui tourne en production sur Bolt/Unifying/BT/wired). C'est 0BSD → pas de friction de
license ; l'attribution upstream (`lus/logy`, dossier Drive Logitech) doit rester créditée
(contrat du fork, `OpenLogi/crates/openlogi-hidpp/AGENTS.md` « Legal fact about the code's origin »).
Alternative seulement si besoin de divergence : fork local (modèle OpenLogi).
⚠️ **Divergence version** : OpenLogi workspace versionne le fork à `0.9.0` (unified versioning du
workspace, `version.workspace = true`) ; c'est la même version publiée sur crates.io → cohérent.

### 2.2 Surface minimale à consommer (pointage, sans re-détail)

- Couche transport : `openlogi-hid` = le `HidBackend` branché sur `async-hid`
  (framing 0x10/0x11, split court/long endpoint, composite) — `OpenLogi/crates/openlogi-hid`.
- Couche protocole : `hidpp` (lib) = `known_features!` registry + `FeatureEndpoint` + `num_enum`
  pour les discriminants wire + `bitflags` (`from_bits_retain`) — typed end-to-end, une valeur wire
  inconnue = **erreur** pas default silencieux (`OpenLogi/crates/openlogi-hidpp/AGENTS.md`).
- Couche device : `openlogi-device` = énumération, probe, écritures, sessions, pairing, **sans
  host** (seam `HidBackend`, `crates/openlogi-device/AGENTS.md`) — c'est la couche que HIDra devrait
  isoler derrière un port `HidBackend` pour rester testable/wasm.
- Détail framing / feature set / root ping : **voir volet A**
  ([`r1-A-ubs-protocol.md`](./r1-A-ubs-protocol.md) § 0.1 + registres).

---

## 3. Détails par domaine (croisés OpenLogi)

### 3.1 Accès HID raw (protocole UBS Logitech)

- **`async-hid` 0.5.3** — « async library for interacting with HID devices »,
  [sidit77/async-hid](https://github.com/sidit77/async-hid), MIT. README : « aims to be a
  replacement for hidapi-rs **without the baggage that comes from being a wrapper around a C
  library** ». Backend Linux = `hidraw` direct ; `read_input_report`/`write_output_report` asynchrones
  (async-io/tokio) ; `enumerate`/`open` bloquants sous Linux. Actif 0.4.x 2025 → 0.5.x 2026 ; ~24 k/90 j.
  - **Hotplug sans udev** : `HidBackend::watch()` expose un stream `DeviceEvent`
    ([docs.rs 0.5.3](https://docs.rs/async-hid/0.5.3/async_hid/struct.HidBackend.html) : « Listen for
    device connect/disconnect events »). OpenLogi l'utilise tel quel
    (`openlogi-hid/src/transport.rs:328` → `HID_BACKEND.watch()`, chaque event → re-énumération).
  - **Preuve production** : OpenLogi pilote ses devices HID++ via un **fork** d'`async-hid`
    (`openlogi-async-hid` 0.5.3-openlogi.1). ⚠️ Le fork existe pour des raisons internes OpenLogi
    (repo `AprilNEA/async-hid`) ; pour un démarrage HIDra, partir du **publié 0.5.3** est le choix
    sain, et n'adopter le fork qu'en cas de besoin. ⚠️ **incertain** : je n'ai pas comparé les
    diff du fork vs 0.5.3 ; je n'ai pas testé avec un récepteur Bolt/Unifying réel.
- **`hidapi` 2.6.7** — « Rust-y wrapper around hidapi », [ruabmbua/hidapi-rs](https://github.com/ruabmbua/hidapi-rs),
  MIT, 11 M tl (beaucoup plus d'adoption qu'`async-hid`). Backend Linux : **hidraw** (USB **+ BT**,
  kernel ≥ 2.6.39) **et libusb** (USB seul) — [README libusb/hidapi](https://github.com/libusb/hidapi/blob/master/README.md).
  - Limite documentée : « the hidraw backend … will only communicate with devices which have hidraw
    nodes … Keyboards, mice, and some other devices which are blacklisted from having hidraw nodes
    will not work. »
  - Rootless : « On Linux, you will need to install an udev rule file with your application for
    unprivileged users to be able to access HID devices with hidapi » (README) → règle udev livrée
    par HIDra (modèle `Solaar/rules.d/42-logitech-unify-permissions.rules` ou
    `OpenLogi/packaging/linux/udev/70-openlogi.rules`, §5.4).
  - API **synchrone** → à wrapper (`spawn_blocking`) si le cœur est tokio. Nécessite `libhidapi-dev`
    (absent du besoin si `async-hid`).
- **Choix recommandé** : `async-hid` 0.5.3 (pure Rust, async, zéro lib C, même pattern que OpenLogi,
  `watch()` intégré). `hidapi` 2.6.7 reste l'alternative « plus d'adoption + BT garanti » si l'API
  sync est acceptable. ⚠️ Le risque d'**exclusivité** `hidraw` (un seul `O_RDWR` à la fois sur le
  device) est commun aux deux et à Solaar — à valider avec du matériel (volet A/B).

### 3.2 uinput / evdev

- **`evdev` 0.13.2** — [cmr/evdev](https://github.com/cmr/evdev), Apache-2.0 OR MIT. README : « This
  crate is a **re-implementation of `libevdev` in rust** » → **aucune dépendance C** (contrairement
  à `evdev-rs`). Périmètre : lecture des flux evdev (`fetch_events`, gestion `SYN_DROPPED`) **et**
  **création de devices virtuels uinput** (« also provides functionality for interacting with
  uinput »). MSRV 1.64. ~1,08 M/90 j.
  - **C'est le choix d'OpenLogi** : `openlogi-hook` (evdev+uinput, grab) + `openlogi-inject`
    (uinput virtual keyboard) le consomment (`OpenLogi/Cargo.toml:85`, manifests des deux crates).
  - Limite README : pas d'abstraction gamepad, « nor is one planned ».
- **Pas de crate `uinput-rs`** sur crates.io ; l'équivalent idiomatique = module `evdev::uinput`.
- **Droits rootless** : écrire `/dev/uinput` demande l'accès en écriture. Modèles dans le repo :
  - `Solaar/rules.d/42-logitech-unify-permissions.rules` :
    `KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"`.
  - `OpenLogi/packaging/linux/udev/70-openlogi.rules` : `KERNEL=="uinput", TAG+="uaccess",
    OPTIONS+="static_node=uinput"` **+** règles `hidraw` (USB `ATTRS{idVendor}=="046d"` **et** BT
    `KERNELS=="*:046D:*"`) **+** règles `input`/`event*` scope `ID_INPUT_MOUSE=="1"` (le hook lit
    `/dev/input/event*` pour grab le pointeur ; un clavier Logitech ne doit jamais être lisible
    en session). **À livrer dans HIDra** (même modèle), `uaccess` = ACL par logind pour les
    utilisateurs « seatés » (pas de root au runtime ; la règle va dans `/etc/udev/rules.d/` = root
    une fois à l'install).

### 3.3 udev (hotplug)

- **`udev` 0.9.3** — [Smithay/udev-rs](https://github.com/Smithay/udev-rs), MIT, maintenu Drakulix.
  0.9.3 (2025-01-23), 0.9.x en 2024. ~2,1 M/90 j. Features `mio`/`send`/`hwdb`. Binding libudev
  (`libudev-sys` 0.1.4, dormant mais stable, 25 M tl).
- **Écart OpenLogi (important)** : OpenLogi **n'utilise pas** le crate `udev` (absent du lock). Il
  détecte le hotplug par (a) `async-hid::HidBackend::watch()` (event-first,
  `openlogi-hid/src/transport.rs`) et (b) **re-probe directe** des fichiers de device /
  `openlogi-permissions` (reads-only), avec un low-frequency recovery scan
  (`openlogi-device/src/inventory`, « OS hotplug and HID++ lifecycle notifications are identity-free
  hints that request authoritative full re-enumeration »).
- **Choix** : pour HIDra, `async-hid` (recommandé §3.1) **déjà** fournit le hotplug via `watch()` ;
  ajouter `udev` 0.9.3 n'est utile que si on veut un canal hotplug **indépendant** du transport HID
  (ex. réagir aussi aux nodes `input`/`event*` pour le grab). Optionnel, pas bloquant.

### 3.4 D-Bus

- **`zbus` 6.5.0** — [z-galaxy/zbus](https://github.com/z-galaxy/zbus), MIT, pure Rust, 124,8 M tl,
  MSRV 1.89, releases quasi hebdo.
  - **Exposition d'interface** du démon : derive `#[zbus::interface]` (pattern repris par les
    plugins Tauri — cf. `tauri-plugin-single-instance` qui implémente une interface `org…DBus`
    avec zbus).
  - **Activation à la demande** (le mécanisme demandé) : `zbus::fdo::DBusProxy` expose
    `start_service_by_name` + `get_name_owner`
    ([docs.rs fdo::DBusProxy](https://docs.rs/zbus/latest/zbus/fdo/struct.DBusProxy.html)) → un
    client (tray/UI) **active** un service déclaré en D-Bus activation (unit avec section `[D-Bus]`)
    sans depender de GNOME Shell. ⚠️ **OpenLogi est sur `zbus = "5"`** (5.13.2) ; passer en **6**
    (stable actuelle) pour HIDra, pinner en `6`.
  - Limite : jeune (2020), breaking 4→5→6 → à pinner.
- **`sd-bus` n'existe pas en crate** (404 API) ; équivalents : crate `systemd` (binding libsystemd)
  ou `zbus` (recommandé, sans lib C).

### 3.5 systemd (user service)

- **`zbus_systemd` 0.26201.0** — [lucab/zbus_systemd](https://github.com/lucab/zbus_systemd),
  « pure-Rust library to interact with systemd DBus services », dépend `zbus ^6`. Piloter le manager
  (user) par D-Bus : démarrer/arrêter/activer une unit **sans shell**.
- **`systemd` 0.11.1** — [codyps/rust-systemd](https://github.com/codyps/rust-systemd), binding
  libsystemd/libelogind (sd_notify, journal, sd_daemon). **LGPL-2.1-or-later WITH GCC-exception-2.0**
  (mentionner dans la license) ; nécessite `libsystemd-dev`. Optionnel si `zbus_systemd` suffit.
- **Contrat stable** : le **fichier** user service (`.service` + `[D-Bus]`) est le contrat ;
  `systemctl --user start/enable` (shell) reste la référence. Référence projet :
  `OpenLogi/packaging/linux/systemd/openlogi-agent.service` :
  `After=graphical-session.target`, `Restart=on-failure`, `RestartSec=5`, `WantedBy=graphical-session.target`.
  (C'est le template exact de l'unit démon de HIDra — headless, relance, lié à la session graphique.)
- ⚠️ **incertain** : couverture exacte du bus *user* vs *system* par `zbus_systemd` — à valider au
  build (le manager user s'expose sur le session bus).

### 3.6 Wayland : détection du focus fenêtre (point le plus fragile)

> **Correction majeure vs le brouillon antérieur** : la solution GNOME n'est **pas** AT-SPI, et le
> protocole wlroots se prend dans le crate **`wayland-protocols-wlr`** (pas scan XML manuel). Preuve
> : OpenLogi livre une implémentation **complète et en production** du focus applicatif Linux dans
> `OpenLogi/crates/openlogi-hook/src/linux/foreground/`.

Sélection par session (code : `foreground.rs:142-179`, `detect_frontmost_source`) :

| Backend | Crate / mécanisme | Où ça marche | Source (code OpenLogi) |
|---|---|---|---|
| **wlr-foreign-toplevel** | `wayland-protocols-wlr` 0.3 `foreign_toplevel::v1` → `zwlr_foreign_toplevel_handle_v1` : lit `app_id` + `state` ; **frontmost = le toplevel dont `state` contient `activated`** | wlroots (Sway, Hyprland, river, Wayfire…) ; **pas** Mutter/KWin | `wlr_foreign_toplevel.rs:1-21` (« This protocol is implemented by wlroots-based compositors … GNOME (Mutter) and KDE (KWin) do not advertise it »), `:42-49` (`is_activated`), `:120-125` (frontmost = `activated`) |
| **gnome-shell (extension)** | **Extension GNOME Shell** qui exporte le `WM_CLASS` de la fenêtre focale sur D-Bus (`org.openlogi.Frontmost`, path `/org/openlogi/Frontmost`, méthode `GetFocusedWmClass() -> s`, signal `FocusedWmClassChanged(s)`) + `zbus` | **GNOME/Mutter** (Wayland) — « a privileged GNOME Shell extension is the only way to read the focused window on a GNOME Wayland session » ; `org.gnome.Shell.Eval` désactivé par défaut | `gnome_shell.rs:1-11`, proxy `:38-52`, README de l'extension |
| **x11** | `x11rb` (randr) → `WM_CLASS` class | X11 + XWayland (fallback universel) | `x11.rs`, `OpenLogi/crates/openlogi-hook/Cargo.toml:23` (`x11rb features=["randr"]`) |
| **null** | répond toujours `None` | fallback si rien de reachable | `foreground.rs:78-98` |

- **L'extension GNOME est livrée dans le repo** :
  `OpenLogi/crates/openlogi-hook/gnome-shell-extension/openlogi-frontmost@openlogi.dev/`
  (`metadata.json` : `shell-version ["45".."50"]`, `name "OpenLogi Frontmost Window"` ; README :
  « GNOME (Mutter) does not let ordinary clients see which window is focused on Wayland, and it
  implements neither `wlr-foreign-toplevel` nor a focused-window portal »).
- **`atspi` 0.30.0** est une **alternative/fallback futur** (code : « AT-SPI remains a future
  fallback », `foreground.rs:138-140`), **pas** le choix OpenLogi. Limite : désactivable par
  l'utilisateur (accessibilité GNOME).
- **Recommandation HIDra** : reproduire la cascade d'OpenLogi —
  `wayland-client` 0.31.15 + **`wayland-protocols-wlr` 0.3.12** (feature `client`) pour wlroots +
  une **extension GNOME Shell D-Bus** (modèle direct du fichier ci-dessus) pour GNOME +
  `x11rb` 0.14 (randr) en fallback XWayland. C'est le point **le plus fragile** de la stack
  (dépend d'un add-on GNOME / du compositeur) — prévoir dégradation (`None` → pas de profils par app).

---

## 4. Tauri 2 sur Ubuntu 26.04 (webkit2gtk-4.1 / GTK3)

### 4.1 Versions

- **Tauri 2 stable : `2.13.0`** (2026-11-28) — API crates.io `max_stable_version = 2.13.0`.
  2.12.7 (2026-11-18), 2.12.6 (2026-11-16)… ; **Tauri 3 en alpha** (`3.0.0-alpha.6`, 2026-11-06) → à éviter.
- MSRV `tauri` 2.13.0 : **1.92** (champ `rust-version` sur crates.io, version 2.13.0).
- Pile GUI de 2.13.0 (vérifié dans le `Cargo.toml` source, tag `tauri-v2.13.0`,
  `/tmp/opencode/tauri-2.13.0/Cargo.toml`) :
  - Linux : `gtk` (feature `v3_24`, **GTK 3**) + `webkit2gtk` **3** (feature `v2_40`) —
    `[target.'cfg(any(target_os = "linux", …))'.dependencies.webkit2gtk]`, `:336`.
  - Transitifs (Cargo.lock local) : `wry 0.58.2`, `tao 0.38.0`, `muda 0.22.0`, `tray-icon 0.27.0`,
    `webkit2gtk 3.0.0`, `webkit2gtk-sys 3.0.0`, `gtk 0.19.0`, `glib 0.22.11`, `soup3-sys 0.9.0`.
  - Confirmé par les notes de release [2.13.0](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) :
    « Update `gtk` to 0.19, `webkit2gtk` to 3, `wry` to 0.58, `tao` to 0.38, `muda` to 0.22 and
    `tray-icon` to 0.27 ».
- **Pourquoi Tauri 2.13+ (correction)** : le brouillon antérieur invoquait des avis RustSec
  « gtk-rs GTK3 no longer maintained » (RUSTSEC-2024-04xx). Ces avis ont été **retraits** :
  [RUSTSEC-2024-0420](https://rustsec.org/advisories/RUSTSEC-2024-0420.html) porte « **This advisory
  has been withdrawn and should be ignored** … The gtk-rs repository was unarchived … Development
  was picked up again » (last modified 2026-09-08). La motivation réelle à rester ≥ 2.13 est de
  consommer la **génération gtk-rs 0.19 / webkit2gtk 3.0 / glib 0.22** (revivifiée) avec
  `webkit2gtk-4.1` ≥ 2.40 — pas d'échapper à un avis maintenu. (Certains avis de la génération 0.18,
  ex. RUSTSEC-2024-0429 glib 0.18.5 unsoundness, restaient actifs à l'époque ; 2.13+ les évite
  indirectement en montant la pile.) ⚠️ n'a pas re-vérifié individuellement chaque ID 0411–0420.
- **Clarification numérotation (source vérifiée)** : le *crate Rust* `webkit2gtk` est en **3.0.0**
  (2026-11-19) et son `webkit2gtk-sys` 3.0.0 cherche via pkg-config la **lib C `webkit2gtk-4.1`**
  (métadonnées `system-deps` : `name = "webkit2gtk-4.1"`, min 2.4, features v2_6→v2_40 — source
  locale `/tmp/opencode/webkit2gtk-sys-3.0.0/Cargo.toml:50-106`). Le « 4.1 » d'Ubuntu est bien la
  bonne famille (GTK3 + libsoup3 — [mcatanzaro, « WebKitGTK API Versions Demystified »](https://blogs.gnome.org/mcatanzaro/2025/04/28/webkitgtk-api-versions/)) ;
  **`webkitgtk-6.0` (GTK4) n'est PAS utilisé par Tauri 2.**

### 4.2 Ubuntu 26.04 « Resolute Raccoon »

- `libwebkit2gtk-4.1-dev` publié pour Resolute, **2.52.6-0ubuntu0.26.04.1**, section **main** —
  [packages.ubuntu.com/resolute/libwebkit2gtk-4.1-dev](https://packages.ubuntu.com/resolute/libwebkit2gtk-4.1-dev),
  [Launchpad](https://launchpad.net/ubuntu/+source/webkit2gtk/2.52.6-0ubuntu0.26.04.1).
  → satisfait `webkit2gtk-4.1` ≥ 2.40 (feature `v2_40`) exigée par Tauri 2.13.
- Paquets vérifiés présents sur Resolute (packages.ubuntu.com, 2026-11-30) :
  `libwebkit2gtk-4.1-dev`, `libwebkit2gtk-4.1-0`, `libayatana-appindicator3-dev`, `libudev-dev`,
  `libsystemd-dev`, `libxdo-dev`, `librsvg2-dev`, `libssl-dev`, `libglib2.0-dev`, `pkg-config`,
  `build-essential` (titre de page « in resolute » pour chacun).
- ⚠️ **WebKitGTK 2.52 sur Ubuntu 26.04** : à **valider sur la machine cible** dès le premier build
  Tauri (WebKitGTK recent a eu des incidents de fenêtre blanche/SIGABRT rapportés sur des versions
  2.x antérieures) ; 2.52.6 (updates) est le point de départ. GAP sur le comportement exact.

### 4.3 Features Cargo de `tauri` 2.13.0 (vérifié source `/tmp/opencode/tauri-2.13.0/Cargo.toml`)

`default = ["wry", "compression", "common-controls-v6", "dynamic-acl", "x11", "dbus"]` :
- `wry = ["webview2-com", "webkit2gtk", "tauri-runtime-wry"]` (`:132`) → sur Linux, active
  `webkit2gtk` (webview).
- `dbus = ["tauri-runtime-wry?/dbus"]` (`:78`) → **thème** Linux via dbus, **pas** un mécanisme
  d'activation (l'activation se fait côté unit systemd + `zbus`, §3.4/§5.3).
- `tray-icon = ["dep:tray-icon"]` (`:122`) → **hors defaults**, à ajouter explicitement.
- `linux-ksni = ["tray-icon?/ksni"]` (`:99`) → **nouveau 2.13.0** : tray via StatusNotifierItem
  (crate `ksni`), active `TrayIconEvent::Click` gauche/milieu + tooltips sur Linux (§5.2).
- Sous le capot (Cargo.lock) : `webkit2gtk 3.0.0` / `gtk 0.19.0` / `tray-icon 0.27.0` / `muda 0.22.0`.

---

## 5. Fonctionnalités Tauri demandées

### 5.1 Autostart

- **`tauri-plugin-autostart` 2.7.0** (2026-10-01) — API `enable`/`disable`/`is_enabled` ;
  permissions `autostart:allow-enable`, `autostart:allow-disable`, `autostart:allow-is-enabled`
  (source locale `tauri-plugin-autostart-2.7.0/permissions/default.toml`).
- Implémentation : dépend de **`auto-launch` 0.6** (manifest plugin, `[dependencies.auto-launch]
  version = "0.6"`, `/tmp/opencode/tauri-plugin-autostart-2.7.0/Cargo.toml`). Le plugin construit
  `AutoLaunchBuilder` sans fixer le mode Linux (source locale `autostart-lib.rs:219-275`).
- `auto-launch` 0.6 (0.6.0, 2026-01-10, [zzzgydi/auto-launch](https://github.com/zzzgydi/auto-launch))
  documente **deux** modes Linux : **XDG Autostart** (`.desktop` dans `~/.config/autostart/`,
  **défaut**) **et systemd** (user service `~/.config/systemd/user/` + `systemctl --user enable`).
  Le plugin Tauri n'expose pas le mode systemd → **par défaut = `.desktop` XDG** uniquement.
- ⚠️ **Limite pour l'architecture HIDra** : un `.desktop` autostart **n'est pas un service**
  (pas de `Restart=`, pas de re-launch propre). Le socle démon headless doit s'appuyer sur un
  **systemd user service** (template `OpenLogi/packaging/linux/systemd/openlogi-agent.service`,
  §3.5). Le plugin Tauri autostart reste utile comme *fallback* / pour lancer l'UI, mais le
  **démon = user service** (auto-`enable` via `zbus_systemd`).

### 5.2 Tray (system tray)

- Tauri 2 : feature `tray-icon` + `TrayIconBuilder` (guide [System Tray](https://v2.tauri.app/learn/system-tray/)).
- Implémentation : `muda` 0.22 + `tray-icon` 0.27, feature **`libappindicator`** par défaut
  (Cargo.toml tauri 2.13.0 : `tray-icon` avec features `["serde","libappindicator"]`, `:351-353`)
  → sous GNOME/Ubuntu l'icône passe par **AppIndicator/KStatusNotifierItem** → nécessite
  `libayatana-appindicator3-dev` (§4.2) ; sur GNOME pur, l'icône ne s'affiche que si le porteur
  d'indicateurs du desktop l'affiche.
- **Événements souris** : le chemin `libappindicator` traditionnel n'émète **pas** de
  `TrayIconEvent::Click` fiable sur Linux. **Nouveau** : la feature **`linux-ksni`** de Tauri 2.13.0
  (via `ksni` 0.3.8) « enables `TrayIconEvent::Click` for left and middle clicks and tooltips on
  Linux » ([release notes 2.13.0](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0)).
  ⚠️ À activer et valider sur Resolute ; tant que ce n'est pas activé, concevoir le tray comme
  **menu** (clic → menu) et prévoir le cas « icône invisible » (départ via `.desktop`/D-Bus).
- Permissions (si le tray est pilotable depuis le webview) : `core:tray:*` (`core:tray:default`
  inclut `allow-new`, `allow-set-menu`, `allow-set-icon`, `allow-show-menu`…). Tray créé 100 % côté
  Rust (`setup`) = **aucune** capability requise.

### 5.3 Lancement de l'UI à la demande (activation)

1. **Single instance + hand-off D-Bus** — `tauri-plugin-single-instance` 2.5.5 : sous Linux, la
   première instance revendique un **nom D-Bus** et sert l'interface `org.SingleInstance.DBus` ; les
   suivantes appellent `ExecuteCallback` (argv + cwd) puis sortent. **Source (v2, primaire, lue
   directement)** : `dbus_name = <identifier>` + `.push_str(".SingleInstance")`,
   `replace_existing_names(false)` / `allow_name_replacements(false)`,
   `#[interface(name = "org.SingleInstance.DBus")]` (
   [platform_impl/linux.rs](https://raw.githubusercontent.com/tauri-apps/plugins-workspace/v2/plugins/single-instance/src/platform_impl/linux.rs)).
   ⚠️ La doc [v2.tauri.app/plugin/single-instance](https://v2.tauri.app/plugin/single-instance/)
   écrit `org.<identifier>.SingleInstance`, mais la **source v2 lue ne préfixe pas `org.`** → le nom
   exact est `<identifier>.SingleInstance` (à re-vérifier sur la version 2.5.5 publiée si la doc a
   raison). **Aucune API JS → pas de capability.** C'est le mécanisme naturel « clic tray / relance
   binaire → focaliser l'UI déjà ouverte ».
2. **Activation D-Bus « activator » du démon** (le pattern du ticket) :
   - le cœur expose une interface D-Bus avec `zbus` (`#[zbus::interface]`, ex.
     `net.netauratech.hidra1` / `/net/netauratech/hidra1`) ; l'unit systemd dédie `[D-Bus] Name=…`.
   - le client (tray/UI) appelle `zbus::fdo::DBusProxy::start_service_by_name(« … »)`
     ([docs.rs DBusProxy](https://docs.rs/zbus/latest/zbus/fdo/struct.DBusProxy.html)) → systemd
     démarre le démon si absent, le client se connecte. Équivalent « Activator » sans depender de
     GNOME Shell.
   - ⚠️ **GAP (honnête)** : il n'y a pas de plugin Tauri officiel « D-Bus activator » ; la feature
     `dbus` de Tauri 2 sert au *thème* (§4.3). Le pattern ci-dessus est le chemin standard desktop
     Linux (unit + `[D-Bus]` + `.desktop` avec `DBusActivatable=true` + `start_service_by_name`)
     mais sans doc Tauri dédiée → à prototyper au build.
3. **Activation de sa propre fenêtre** (une fois l'UI ouverte depuis le tray) : protocole
   **`xdg-activation-v1`** (staging, inclus dans `wayland-protocols` 0.32.13,
   `protocols/staging/xdg-activation`), sans lequel une fenêtre créée depuis un clic tray peut
   rester au 2e plan sur certains compositors.

### 5.4 Permissions / capabilities Tauri

Modèle de sécurité Tauri 2 : commandes JS bloquées par défaut, autorisées par **capabilities**
(`src-tauri/capabilities/*.json`). Pour HIDra (UI qui pilote le démon via commandes Rust, pas JS) :
- `core:tray:allow-new`, `core:tray:allow-set-menu`, `core:tray:allow-set-icon`,
  `core:tray:allow-show-menu` (+ `allow-set-visible`) **si** le tray est pilotable JS — sinon rien.
- `core:window:allow-show`, `core:window:allow-set-focus` (si la logique « montrer la fenêtre » est
  pilotée JS).
- `autostart:allow-enable` / `allow-disable` / `allow-is-enabled` (source locale permissions).
- `global-shortcut:allow-register`/`allow-unregister`/`allow-is-registered` — **mais** ⚠️ le plugin
  `tauri-plugin-global-shortcut` est **X11-only sur Linux** (README `global-hotkey`, ligne du tableau
  §1.2 ; §8) → inopérant sur Wayland pur.
- Pas de capability pour `single-instance` (pas d'API JS).
- ⚠️ La doc Tauri insiste : « By default all potentially dangerous plugin commands and scopes are
  blocked » (pages plugins) → lister explicitement, pas de wildcard.

---

## 6. Dépendances système apt (Ubuntu 26.04 Resolute)

**Officielles Tauri 2** (page [Prerequisites → Linux/Debian](https://tauri.app/start/prerequisites/),
maj 2026-08-20) :
```sh
sudo apt update
sudo apt install libwebkit2gtk-4.1-dev \
  build-essential curl wget file \
  libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev
```
- ⚠️ `libxdo-dev` : toujours listé, mais la release 2.13.0 déclare « The `linux-libxdo` feature is
  now a no-op since `muda` no longer has the `libxdo` feature » → **optionnel** avec Tauri 2.13
  (garde-le au 1er build par prudence, puis retire-le).
- `libwebkit2gtk-4.1-dev` 2.52.6 (main, §4.2) ; `libayatana-appindicator3-dev` = tray sur desktops
  AppIndicator (GNOME) (§5.2).

**En complément, pour le CŒUR** (hors Tauri) — noms de paquets standards Ubuntu (⚠️ non vérifiés
un par un sur Resolute, `gap` mineur) :
- `pkg-config` (requis par tous les `-sys` ; présent sur Resolute).
- `libudev-dev` — **uniquement** si on retient le crate `udev` (§3.3 ; OpenLogi n'en a pas besoin).
- `libhidapi-dev` — **uniquement** si on retient `hidapi` (pas besoin avec `async-hid`, pure Rust).
- `libsystemd-dev` — **uniquement** si on retient le crate `systemd` (0.11.1, binding libsystemd).
- Pas de `libxkbcommon`/`libwayland` séparés requis au build : `wayland-client`/`wayland-protocols-wlr`
  sont pure Rust (pas de FFI) ; `evdev` est pure Rust (pas de libevdev C).

**Règle udev rootless** (à livrer dans HIDra, modèle `Solaar/rules.d/…` +
`OpenLogi/packaging/linux/udev/70-openlogi.rules`, §3.2) : `hidraw` (USB `046d` + BT `*:046D:*`),
`uinput` (`uaccess` + `static_node`), et `input`/`event*` scope `ID_INPUT_MOUSE=="1"`. Installation
= `sudo` **une fois** (`/etc/udev/rules.d/`), pas de root au runtime.

---

## 7. Versions cibles (résumé)

```
Toolchain :
  rustc/cargo   : stable 1.100.x (rustup) — plafond MSRV = 1.92 (tauri 2.13 / webkit2gtk-sys 3.0)
  Node.js       : LTS (nodejs.org index.json : v26.13.1 « Lithium » / v24.22.3 « Krypton »)
                  → Tauri n'impose aucun framework web ; Node requis seulement si JS framework
                  (@tauri-apps/cli 2.13.0 : engines node >= 10)

Cœur (démon headless, tokio) :
  async-hid        0.5.3      # HID raw UBS (pure Rust, hidraw) + watch() — alt : hidapi 2.6.7
  evdev            0.13.2     # uinput (virtual devices) + lecture evdev  [OpenLogi : 0.13]
  udev             0.9.3      # hotplug — OPTIONNEL (async-hid::watch() suffit souvent)
  zbus             6          # D-Bus : interface démo + start_service_by_name  [OpenLogi : 5]
  zbus_systemd     0.26201.0  # piloter le user service sans shell (pure Rust)
  # systemd        0.11.1     # optionnel (LGPL-2.1+GCC-exception, binding libsystemd)
  tokio            1.x        # runtime (1.54.1 stable)
  wayland-client   0.31.15    # + wayland-protocols 0.32.13 (client, staging)
  wayland-protocols-wlr 0.3.12  # wlr-foreign-toplevel-management (focus wlroots)  [OpenLogi : 0.3]
  x11rb            0.14       # focus X11/XWayland (randr)  [OpenLogi : 0.13]
  # atspi          0.30.0     # ALTERNATIVE focus GNOME (pas le choix OpenLogi ; désactivable)
  openlogi-hidpp   0.9.0      # Protocole HID++ (0BSD, maintenu) — see §2

UI (Tauri 2) :
  tauri            2.13.0     # features : ["tray-icon", "linux-ksni" (optionnel)]
  tauri-build      2.8.0      # build-dependency (pair de tauri 2.13)
  tauri-plugin-autostart        2.7.0   # .desktop XDG (fallback) — pas le socle démon
  tauri-plugin-single-instance  2.5.5   # nom D-Bus <id>.SingleInstance + org.SingleInstance.DBus (zbus)
  # tauri-plugin-global-shortcut 2.4.1  # ⚠️ X11-only — à éviter sur Wayland

CLI / npm :
  @tauri-apps/cli  2.13.0     # (pair de tauri 2.13.0)
  @tauri-apps/api  2.13.0

Système (Ubuntu 26.04 Resolute) :
  libwebkit2gtk-4.1-dev (2.52.6, main), build-essential, curl, wget, file, libssl-dev,
  libayatana-appindicator3-dev, librsvg2-dev, [libxdo-dev — no-op depuis tauri 2.13],
  pkg-config ; + cœurs conditionnels : libudev-dev (si udev), libhidapi-dev (si hidapi),
  libsystemd-dev (si crate systemd) ; + règle udev Logitech 046d + uinput uaccess (§6)
```

---

## 8. Points ⚠️ et Gaps

**⚠️**
- **Focus Wayland** : le chemin GNOME repose sur une **extension GNOME Shell** livrée (pas un
  crate standard), et wlroots via `wayland-protocols-wlr` ; AT-SPI n'est qu'un fallback futur.
  C'est le point le plus fragile — reproduire la cascade OpenLogi + prévoir dégradation `None`.
- **WebKitGTK 2.52 sur Ubuntu 26.04** : à valider sur la machine (2.52.6 updates en place, §4.2).
- **Tray Linux** : événements clic seulement avec la feature `linux-ksni` (Tauri 2.13.0) ; sinon
  menu ; visibilité GNOME dépend du porteur d'indicateurs.
- **`tauri-plugin-global-shortcut`** : `global-hotkey` = « Linux (X11 Only) » (README) → inopérant
  sur Wayland pur.
- **`zbus_systemd`** : couverture bus *user* vs *system* non vérifiée dans les docs lues → à
  confirmer au build.
- **`async-hid` 0.5.3 vs fork `openlogi-async-hid`** : OpenLogi produit le fork ; démarrage HIDra
  sur le publié 0.5.3, diff non comparé ici.
- **`libudev-dev` / `libsystemd-dev` / `libhidapi-dev`** : noms de paquets supposés (standards
  Ubuntu), non vérifiés un par un sur Resolute (gap mineur).
- **zbus 5 (OpenLogi) vs 6 (stable)** : passer en 6 pour HIDra ; surveiller les breaking.

**Gaps (indécidables avec les sources consultées)**
- Pas de plugin Tauri officiel « D-Bus activator » : le pattern unit `[D-Bus]` +
  `DBusProxy::start_service_by_name` est le chemin standard desktop, sans doc Tauri dédiée →
  à prototyper.
- **KWin** (Ubuntu 26.04) : support effectif d'un protocole de focus de fenêtre non tranché
  (OpenLogi traite KWin comme « ne publie pas wlr-foreign-toplevel » ; pas de backend KWin
  dédié dans le code consulté) → à tester sur machine ; fallback XWayland.
- **Comportement exact du daemon systemd user + bus de session** en mode « lingering » sur
  Resolute : non vérifié (à valider au build).
- **Exclusivité d'ouverture `hidraw`** entre le démon HIDra et d'autres clients (Solaar, etc.) :
  comportement kernel connu (un seul `O_RDWR`) mais non testé ici → à valider avec du matériel
  (volet A/B du ticket R1).
- **Diff exact du fork `openlogi-async-hid` vs `async-hid` 0.5.3** : non lu ici (source
  `AprilNEA/async-hid`) → à consulter si besoin de re-produire un fix spécifique.

---

## 9. Synthèse de la stack recommandée (HIDra)

- **Cœur (démon headless, tokio)** : `async-hid` 0.5.3 (HID++ UBS, `watch()`) · `evdev` 0.13.2
  (uinput + evdev) · `zbus` 6 (interface + activation) · `zbus_systemd` 0.26201.0 (self-`enable` du
  user service) · `wayland-client` 0.31.15 + `wayland-protocols` 0.32.13 + `wayland-protocols-wlr`
  0.3.12 + `x11rb` 0.14 (cascade focus, modèle OpenLogi) · `udev` 0.9.3 (optionnel) ·
  `openlogi-hidpp` 0.9.0 (protocole HID++ réutilisé).
- **UI (Tauri 2)** : `tauri` 2.13.0 (features `tray-icon`, option `linux-ksni`) ·
  `tauri-build` 2.8.0 · `tauri-plugin-single-instance` 2.5.5 (hand-off D-Bus) ·
  `tauri-plugin-autostart` 2.7.0 (`.desktop`, fallback) · `@tauri-apps/cli`/`api` 2.13.0.
  **Éviter** `tauri-plugin-global-shortcut` sur Wayland.
- **Système** : libwebkit2gtk-4.1-dev 2.52.6 + pile apt Tauri + règle udev Logitech/uinput
  (rootless, `uaccess`).
- **Toolchain** : Rust stable 1.100.x (rustup) + Node LTS.

> **Fichier écrit** : `docs/research/r1-C-rust-tauri-foundation.md` (ce document).
