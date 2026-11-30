# R1 — Volet C : socle Rust/Tauri (crates + Tauri 2 sur Ubuntu 26.04)

> Recherche « R1 — Core: Logitech UBS protocol, rootless Linux access, and Rust/Tauri foundation »,
> carte wayfinder HIDra (repo `NetAuraTech/HIDra`). Volet C uniquement : piste de crates Rust +
> socle Tauri 2 sur Ubuntu 26.04 LTS (Wayland, PipeWire), rootless (pas de root requis au runtime).
>
> Date : 2026-11-30. Méthode : API publique de crates.io (`/api/v1/crates/…`), README sources,
> docs officielles (tauri.app, docs.rs, kernel.org), packages.ubuntu.com / Launchpad pour 26.04
> « Resolute ». Chaque affirmation est citée. `⚠️` = incertain ou contradictoire. **Gap** =
> indécidable avec les sources disponibles.

## 1. Toolchain Rust cible

- Rust stable actuel : **1.100.1** (publié 2026-11-25) — [channel-rust-stable.toml](https://static.rust-lang.org/dist/channel-rust-stable.toml).
- **Recommandation : installer Rust stable 1.100.x via rustup** (Tauri n'est pas encore installé sur la machine ; phase build).
- Contraintes MSRV relevées parmi les crates retenus :
  - `tauri` 2.13.0 → `rust-version = "1.92"` (API crates.io, version 2.13.0) ;
  - `zbus` 6.5.0 → `rust-version = "1.89"` ; `zbus_systemd` 0.26201.0 → 1.89 ;
  - `wayland-protocols` 0.32.13 → 1.86 ; `wayland-client` 0.31.15 → 1.71 ; `evdev` 0.13.2 → 1.64 ;
  - plugin Tauri `autostart`/`single-instance`/`global-shortcut` → 1.90–1.94 (docs Tauri, rubriques « Supported Platforms »).
  - → Un stable ≥ 1.92 couvre tout ; 1.100.1 est donc largement suffisant.

## 2. Tableau de synthèse des crates

| Crate | Rôle dans HIDra | Version stable | Maturité (état / rythme) | Limites connues | Source |
|---|---|---|---|---|---|
| **async-hid** | Accès HID raw (UBS) sans lib C, async | 0.5.3 (2026-06) | Actif (0.4.x 2025, 0.5.x 2026), ~24 k tl/90 j | `enumerate`/`open` bloquants sous Linux (README) ; `read`/`write` async | [crates.io](https://crates.io/crates/async-hid), [README](https://crates.io/api/v1/crates/async-hid/0.5.3/readme) |
| **hidapi** | Accès HID raw (backend C libusb/hidapi) | 2.6.7 (2026-08) | Actif (2.6.x de 2024 à 2026) | API synchrone (bloquante) ; backend `hidraw` : pas de nœud hidraw pour certains claviers/souris ; nécessite une règle udev en mode non-root | [crates.io](https://crates.io/crates/hidapi), [README libusb/hidapi](https://github.com/libusb/hidapi/blob/master/README.md) |
| **evdev** | Lecture evdev **et** création de devices uinput (virtual device) | 0.13.2 (2025-09) | Actif (0.13.x 2025, ~1,08 M tl/90 j) | Pas d'abstraction gamepad (déclarée non prévue, README) ; re-implémentation Rust de libevdev (pas les libs C) | [crates.io](https://crates.io/crates/evdev), [README](https://crates.io/api/v1/crates/evdev/0.13.2/readme) |
| **udev** | Monitoring d'apparition/disparition de devices (hotplug) | 0.9.3 (2025-01) | Actif (0.9.x 2024–2025), maintenu par Drakulix/Smithay | Binding à libudev (lib C systemd, stable) ; `mio` intégré pour l'intégration runtime | [crates.io](https://crates.io/crates/udev) |
| **libudev-sys** | FFI libudev (dépendance de `udev`) | 0.1.4 (2018) | dormant mais stable (thin FFI) ; 25 M tl totaux | aucune API nouvelle depuis 2018 ; libudev elle-même est stabilisée par systemd | [crates.io](https://crates.io/crates/libudev-sys) |
| **zbus** | D-Bus : exposition d'interface du démon, activation, activation UI | 6.5.0 (2026-11-20) | Très actif (réleases quasi hebdo en 2026, 124,8 M tl totaux) | MSRV 1.89 ; la surface API change encore entre 4→5→6 (breaking) ; implémentation pure Rust du protocole | [crates.io](https://crates.io/crates/zbus), [docs.rs](https://docs.rs/zbus/latest/zbus/) |
| **systemd** | sd-bus/sd-daemon/sd-journal (libsystemd/libelogind) | 0.11.1 (2026-10-28) | Actif (0.11.0/0.11.1 oct. 2026) | **LGPL-2.1-or-later + GCC-exception-2.0** ; nécessite libsystemd au build | [crates.io](https://crates.io/crates/systemd) |
| **zbus_systemd** | Piloter le manager systemd (user) via D-Bus, pure Rust | 0.26201.0 (2026-10-21) | Actif (suivi des releases systemd 25x/26x) | Numéro de version calé sur systemd, pas semver classique ; dépend zbus ^6 | [crates.io](https://crates.io/crates/zbus_systemd) |
| **wayland-client** | Client Wayland (protocoles de focus/fenêtres) | 0.31.15 (2026-07-22) | Actif (smithay/wayland-rs, 0.31.x depuis 2025) | — | [crates.io](https://crates.io/crates/wayland-client) |
| **wayland-protocols** | Protocoles générés, dont `ext-foreign-toplevel-list` (feature `staging`) | 0.32.13 (2026-06-19) | Actif (0.32.x 2025–2026) | Protocole staging = pas de garanties de compat ; `wlr-foreign-toplevel-management` **non inclus** dans le crate (vérifié dans les sources) | [crates.io](https://crates.io/crates/wayland-protocols) |
| **atspi** | Fallback « fenêtre focalisée » sur GNOME via AT-SPI2 (zbus-based) | 0.30.0 (2026-05-06) | Actif (odilia-app, dépend de zbus) | AT-SPI peut être désactivé par l'utilisateur (accessibilité GNOME) | [crates.io](https://crates.io/crates/atspi) |
| **tauri** | UI desktop (coque webview) | **2.13.0** (2026-11-28) — stable | Actif ; Tauri 3 en alpha (3.0.0-alpha.6, 2026-11-06) — ne pas cibler | Feature `tray-icon` **hors defaults** ; pile webkit2gtk 4.1 (voir §4) | [crates.io](https://crates.io/crates/tauri), [releases](https://github.com/tauri-apps/tauri/releases) |
| **tauri-plugin-autostart** | Autostart (fichier `.desktop` XDG sous Linux) | 2.7.0 (2026-10-01) | Actif | Passe par `auto-launch` 0.6 (`.desktop` dans `~/.config/autostart`) : pas de persistance « démon » (voir §5.1) | [crates.io](https://crates.io/crates/tauri-plugin-autostart), [docs](https://v2.tauri.app/plugin/autostart/) |
| **tauri-plugin-single-instance** | Instance unique ; **sous Linux : nom D-Bus** (`zbus`) | 2.5.5 (2026-10-28) | Actif | Nom D-Bus `org.<identifier>.SingleInstance` ; à déclarer dans snap/flatpak (docs) | [crates.io](https://crates.io/crates/tauri-plugin-single-instance), [docs](https://v2.tauri.app/plugin/single-instance/) |
| **tauri-plugin-global-shortcut** | Raccourcis globaux | 2.4.1 (2026-10-10) | Actif | ⚠️ `global-hotkey` 0.10.0 : **« Linux (X11 Only) »** (README) → inopérant sur Wayland pur | [crates.io](https://crates.io/crates/tauri-plugin-global-shortcut), [README global-hotkey](https://crates.io/api/v1/crates/global-hotkey/0.10.0/readme) |

### Crates à éviter (et alternative)

| Crate | Pourquoi l'éviter | Alternative |
|---|---|---|
| `uinput` 0.1.3 + `uinput-sys` 0.1.7 (meh/rust-uinput) | dormants depuis **2018** (dernières releases 2018-01/2018-04) | module `uinput` intégré à **`evdev`** (voir README `evdev` : « this crate also provides functionality for interacting with uinput ») |
| `hidraw` 0.0.7 (gm666q/hidraw-rs) | **GPL-2.0-only** + inactif depuis 2023-03 (10,6 k tl totaux) | `async-hid` (pure Rust, hidraw direct) ou `hidapi` |
| `uinput-tokio` 0.1.36 (keyboard-mapping) | niche : WTFPL, ~210 tl/90 j, dernière release 2024-04 ; pas « à éviter » mais sous-mature | `evdev` (uinput synchrone) + runtime de son choix |
| `evdev-rs` 0.6.3 (ndesh26) | pas à éviter (release 2025-09) mais **binding C libevdev** (écarte l'auto-contenu) ; redondant si on choisit `evdev` | garder `evdev` (pure Rust) |
| `input` 0.10.0 (Drakulix/input.rs) | mauvaise couche : c'est **libinput** (gestionnaire d'input), qui *masque* les devices HID bruts — inadapté au protocole UBS | `async-hid` / `hidapi` |
| `sd-bus` (en tant que crate) | **n'existe pas sur crates.io** (404 API) ; `sd-bus` est une lib C systemd | crate `systemd` (0.11.1, binding libsystemd) ou `zbus` (pure Rust, recommandé) |

## 3. Détails par domaine

### 3.1 Accès HID raw (protocole UBS Logitech)

- **`hidapi` (crates.io, 2.6.7)** — « Rust-y wrapper around hidapi », repo [ruabmbua/hidapi-rs](https://github.com/ruabmbua/hidapi-rs), MIT. Enveloppe la lib C [libusb/hidapi](https://github.com/libusb/hidapi).
  - Support Linux : deux backends compilés par défaut, choix au link : **hidraw** (USB **+ Bluetooth**, kernel ≥ 2.6.39) et **libusb** (USB uniquement) — [README libusb/hidapi](https://github.com/libusb/hidapi/blob/master/README.md).
  - Limite documentée (README) : le backend hidraw « will only communicate with devices which have hidraw nodes associated with them. Keyboards, mice, and some other devices which are blacklisted from having hidraw nodes will not work. »
  - **Rootless** : README officiel — « On Linux, you will need to install an udev rule file with your application for unprivileged users to be able to access HID devices with hidapi. Refer to the `69-hid.rules` file in the `udev` directory for an example. »
  - API **synchrone** (`read`/`write` bloquants) ; à wrapper (thread/`spawn_blocking`) si le cœur est async.
  - Paquet système Ubuntu : `libhidapi-dev` est présent sur 26.04 (universe) — [pkgs.org](https://pkgs.org/download/libhidapi-dev), [repology](https://repology.org/project/hidapi/versions).
- **`async-hid` (0.5.3)** — « A async library for interacting with HID devices », [sidit77/async-hid](https://github.com/sidit77/async-hid), MIT. README : « aims to be a replacement for hidapi-rs **without the baggage that comes from being a wrapper around a C library** ».
  - Backend Linux = **hidraw direct** (table « Platform Support » du README) ; `read_input_report`/`write_output_report` asynchrones (async-io ou tokio) ; `enumerate`/`open` bloquants sous Linux (table « Async » du README).
  - Actif : 0.4.0→0.4.4 (mai–juin 2025), 0.5.0→0.5.3 (févr.–juin 2026) ; 70 k tl totaux, 24 k/90 j.
  - Preuve par l'exemple dans cet écosystème : le projet OpenLogi (fork de G Hub en Rust, présent dans ce repo) pilote ses devices HID++ via un fork d'`async-hid` (`async-hid = { package = "openlogi-async-hid", version = "=0.5.3-openlogi.1" }` dans `OpenLogi/Cargo.toml`).
- **Choix recommandé** : `async-hid` 0.5.3 (pure Rust, async, pas de lib C à emporter, même pattern qu'OpenLogi). `hidapi` 2.6.7 reste une alternative crédible (plus d'adoption, backend BT garanti, C std) si l'API synchrone est acceptable. ⚠️ incertain : je n'ai pas testé les deux avec un récepteur Bolt/Unifying ; le risque d'exclusivité `hidraw` (un seul client à la fois sur le device) est commun aux deux.

### 3.2 uinput / evdev

- **`evdev` (0.13.2)** — repo [cmr/evdev](https://github.com/cmr/evdev) (maintenu par coolreader18 en 2025), Apache-2.0 OR MIT. README : « This crate is a **re-implementation of `libevdev` in rust** » → **aucune dépendance C** (contrairement à `evdev-rs`).
  - Périmètre : lecture des flux d'événements evdev (`fetch_events`, gestion de `SYN_DROPPED` avec injection d'état, aligné sur libevdev) **et création de devices virtuels uinput** (« This crate also provides functionality for interacting with uinput » — README ; doc [docs.rs/evdev](https://docs.rs/evdev)).
  - Limites déclarées (README « Limitations ») : aucune abstraction type gamepad (boutons physiques → boutons logiques), « nor is one planned ».
  - Maturité : 2,68 M tl totaux, ~1,08 M/90 j ; 0.13.0/0.13.1/0.13.2 sur 2025 (janv./avr./sept.) ; features `tokio`, `serde`, `stream-trait` ; MSRV 1.64.
  - **Note** : il n'existe pas de crate nommé `uinput-rs` sur crates.io (recherche API : absent) ; l'équivalent idiomatique est le module `evdev::uinput`.
- `uinput` 0.1.3 / `uinput-sys` 0.1.7 : dormants depuis 2018 → éviter (tableau §2).
- `uinput-tokio` 0.1.36 : uinput + tokio + libudev, WTFPL, 2021→2024-04 ; option de repli si besoin d'async natif uinput, mais sous-mature (tableau §2).
- **Choix recommandé** : `evdev` 0.13.2 pour la création des devices virtuels (clavier/souris/consommateur) que HIDra injectera, et pour la lecture evdev le cas échéant.
- **Rootless / droits** : écrire un device uinput demande l'accès en écriture à `/dev/uinput`. Référence directe dans ce repo — la règle udev de Solaar (`Solaar/rules.d/42-logitech-unify-permissions.rules`) :
  ```
  KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"
  ```
  + pour les devices Logitech (`ATTRS{idVendor}=="046d"` sur `hidraw`) : `TAG+="uaccess"`. `uaccess` = ACL par logind pour les utilisateurs « seatés » (wiki Arch Linux, section « Device tags » ; RFE systemd [systemd#38991](https://github.com/systemd/systemd/issues/38991) sur le même mécanisme). → À livrer comme règle udev dans HIDra (même modèle que Solaar), pas de root au runtime.

### 3.3 udev (hotplug)

- **`udev` (0.9.3)** — repo [Smithay/udev-rs](https://github.com/Smithay/udev-rs), MIT, maintenu par Drakulix. 0.9.3 le 2025-01-23, 0.9.1/0.9.2/0.9.0 en 2024 → cadence de maintenance saine. Features `mio` (intégration avec mio 10), `send`, `hwdb`. 8,26 M tl totaux, ~2,1 M/90 j.
- `libudev-sys` 0.1.4 (2018) : binding FFI minimal de libudev ; dormant mais stable ; 25 M tl. libudev fait partie de systemd et son ABI est stable → le risque « crate morte » est faible (identique au cas de nombreux `-sys`).
- Rôle dans HIDra : monitorer l'arrivée/départ des devices HID (récepteur Bolt/Unifying 046d:*, BT `0005:046d:*`) pour re-démarquer l'énumération UBS, sans poller.

### 3.4 D-Bus

- **`zbus` (6.5.0)** — repo [z-galaxy/zbus](https://github.com/z-galaxy/zbus), MIT, « API for D-Bus communication and its wire format ». Pure Rust (aucune lib C dbus) ; 124,8 M tl totaux ; releases 6.1.0→6.5.0 en oct.–nov. 2026 (rythme très soutenu). MSRV 1.89.
  - Exposition d'interface : derive `#[zbus::interface]` (pattern utilisé par les plugins Tauri eux-mêmes — cf. `tauri-plugin-single-instance`, qui implémente `#[interface(name = "org.SingleInstance.DBus")]` avec zbus, source [plugins-workspace v2](https://github.com/tauri-apps/plugins-workspace/blob/v2/plugins/single-instance/src/platform_impl/linux.rs)).
  - **Activation de service** : `zbus::fdo::DBusProxy` expose `start_service_by_name` et `get_name_owner` (vérifié dans la doc [docs.rs/zbus/fdo/DBusProxy](https://docs.rs/zbus/latest/zbus/fdo/struct.DBusProxy.html)) → c'est le mécanisme pour qu'un client (tray/UI) **active à la demande** un service déclaré en D-Bus activation (fichier unit avec section `[D-Bus]`).
  - Limite : le projet est jeune (2020) et a des breaking changes entre 4.x/5.x/6.x ; à pinner en `6`.
- **`sd-bus` n'existe pas en crate Rust** (404 sur l'API crates.io). Les équivalents : crate `systemd` (binding libsystemd) ou `zbus` (recommandé, sans lib C).

### 3.5 systemd (user service)

- **`systemd` (0.11.1)** — repo [codyps/rust-systemd](https://github.com/codyps/rust-systemd), « A rust interface to libsystemd/libelogind provided APIs », 0.11.0/0.11.1 le 2026-10-28 (actif). License **LGPL-2.1-or-later WITH GCC-exception-2.0** → OK pour un binaire dynamiquement lié, à mentionner dans la license de HIDra. Nécessite `libsystemd-dev` au build.
- **`zbus_systemd` (0.26201.0)** — « A pure-Rust library to interact with systemd DBus services » ([lucab/zbus_systemd](https://github.com/lucab/zbus_systemd)), MIT/Apache-2.0, 2026-10-21, dépend `zbus ^6`. Permet de piloter le manager (user) par D-Bus : démarrer/arrêter/activer des units sans shell.
- **Quoi de stable** :
  - Le *fichier* user service (`.service` avec `[Service]`, `[D-Bus]` pour l'activation) est le contrat stable ; systemd est là pour l'interpréter.
  - `systemctl --user start/enable …` (shell) reste la référence ; `zbus_systemd` est le chemin pure-Rust équivalent ; `systemd` (crate) apporte aussi `sd_notify` (ready notification) et le journal.
  - **Recommandation** : `zbus` (démon) + `zbus_systemd` (auto-gestion de l'unit par le démon : self-`enable`/`start`) ; crate `systemd` optionnel si on veut journal/notify sans zbus_systemd. ⚠️ incertain : je n'ai pas vérifié si `zbus_systemd` couvre le bus *user* (par défaut c'est `org.freedesktop.systemd1` — le bus user expose le même manager via `org.freedesktop.systemd1` sur `DBUS_SESSION_BUS_ADDRESS`… en réalité le manager **user** se nomme `org.freedesktop.systemd1` sur le session bus avec `--user` — à valider au build ; gap partiel).

### 3.6 Wayland : détection du focus fenêtre

- **`wayland-client` (0.31.15)** + **`wayland-protocols` (0.32.13)** — repo [smithay/wayland-rs](https://github.com/smithay/wayland-rs), MIT, actifs (0.31.x wayland-client depuis 2025 ; 0.32.x wayland-protocols). `wayland-protocols` a les features `client`/`server`/`staging`/`unstable` (Cargo.toml du crate, vérifié).
- Le protocole pertinent est **`ext-foreign-toplevel-list-v1`** (staging) : inclus dans le crate, module `wayland_protocols::ext::foreign_toplevel_list` sous feature `staging` (vérifié dans les sources 0.32.13, `src/ext.rs`).
  - Ce qu'il donne (XML du protocole, [wayland.app/protocols/ext-foreign-toplevel-list-v1](https://wayland.app/protocols/ext-foreign-toplevel-list-v1)) : la liste des toplevels mappés avec, par handle, `title`, `app_id` (app ID = le `app-id` GTK/tauri du client) et `identifier` (stable tant que la fenêtre est mappée).
  - ⚠️ **Il ne contient PAS d'événement de focus** : les événements du handle sont `closed`, `done`, `title`, `app_id`, `identifier` (XML vérifié dans le crate 0.32.13) ; le protocole est « intentionally minimalistic ». Pour savoir *quelle* fenêtre a le focus, il faut :
    - **wlroots** (Sway 1.11, Hyprland, niri, river, labwc, Wayfire…) : compléter avec `wlr-foreign-toplevel-management-unstable-v1` (événement `state` avec bit `active`). ⚠️ **`wlr-foreign-toplevel-management` n'est PAS inclus dans `wayland-protocols` 0.32.13** (vérifié : absent du dossier `protocols/unstable/` du crate) → il faudra scanner le XML manuellement avec `wayland-scanner` (le crate `wayland-protocols` dépend déjà de `wayland-scanner ^0.31.10`).
    - **GNOME/Mutter** : ⚠️ **Mutter n'offre pas `ext-foreign-toplevel-list`** (table « Compositor Support » de [wayland.app](https://wayland.app/protocols/ext-foreign-toplevel-list-v1), checké sur Mutter 51 = « x » ; confirmé par [lordos.org/wayland-protocols-table](https://lordos.org/wayland-protocols-table/) « KWin 6.7 / Mutter 51 : not offered »). **Fallback GNOME : AT-SPI2 via D-Bus** — crate `atspi` 0.30.0 (2026-05-06, odilia-app, « Pure-Rust, zbus-based AT-SPI2 protocol implementation »). ⚠️ limite : l'accessibilité AT-SPI peut être désactivée par l'utilisateur dans les réglages GNOME.
    - **KWin** : ⚠️ incertain — « not offered » dans la table LordOS (KWin 6.7), mais des références à un travail KDE sur le protocole circulent (gist [probonopd](https://gist.github.com/probonopd/9feb7c20257af5dd915e3a9f2d1f2277)) ; à valider sur le KWin d'Ubuntu 26.04.
  - Table de support des compositors pour `ext-foreign-toplevel-list-v1` (source : [wayland.app](https://wayland.app/protocols/ext-foreign-toplevel-list-v1), colonne « Compositor Support ») : Sway 1.11 ✓, Hyprland 0.57 ✓, niri 26.04 ✓, river 0.5 ✓, labwc 0.20 ✓, Wayfire 0.9 ✗, **Mutter 51 ✗**, KWin 6.7 ✗, Qtile ✗, Weston 15 ✗, GameScope ✗.
- Alternatives/compléments dans le crate `wayland-protocols` 0.32.13 (vérifié dans les sources) : `ext-workspace-v1` (état *workspace* avec bit `active`, pas par fenêtre — utile pour « le workspace actif » mais pas pour la fenêtre focale), `xdg-activation-v1` (activer/focaliser sa propre fenêtre depuis le tray — fortement recommandé, voir §6).
- **Recommandation** : `wayland-client` 0.31.15 + `wayland-protocols` 0.32.13 (features `client`, `staging`) ; implémenter `ext-foreign-toplevel-list` (+ `wlr-foreign-toplevel-management` par scan XML manuel pour wlroots) et un fallback AT-SPI (`atspi` 0.30.0) pour GNOME. ⚠️ La détection du focus « juste » sur Wayland reste le point le plus fragile de toute la stack — prévoir un mécanisme de dégradation (ex. : focus de la dernière fenêtre mappée par app_id si le focus précis n'est pas disponible).

## 4. Tauri 2 sur Ubuntu 26.04 (webkit2gtk 4.1)

### 4.1 Versions

- **Tauri 2 stable : `2.13.0`** (publié 2026-11-28) — [API crates.io](https://crates.io/crates/tauri) (`max_stable_version = 2.13.0`). 2.12.7 (2026-11-18), 2.12.6 (2026-11-16), … ; **Tauri 3 est en alpha** (`3.0.0-alpha.6`, 2026-11-06) — ne pas cibler.
- MSRV de `tauri` 2.13.0 : **rustc 1.92** (champ `rust-version` de la version sur crates.io).
- Pile GUI de Tauri 2.13.0 (vérifié dans le `Cargo.toml` source, tag [`tauri-v2.13.0`](https://github.com/tauri-apps/tauri/blob/tauri-v2.13.0/crates/tauri/Cargo.toml)) :
  - `gtk = { version = "0.19", features = ["v3_24"] }` (GTK **3**) ;
  - `webkit2gtk = { version = "3", features = ["v2_40"] }` ;
  - transitivement : `wry 0.58.2`, `tao 0.38.0`, `muda 0.22` (tray), `tray-icon 0.27` — confirmé par les notes de release [2.13.0](https://github.com/tauri-apps/tauri/releases/tag/tauri-v2.13.0) : « Update `gtk` to 0.19, `webkit2gtk` to 3, `wry` to 0.58, `tao` to 0.38, `muda` to 0.22 and `tray-icon` to 0.27 ».
- ⚠️ **Ne pas rester sous Tauri 2.12.x** : les versions antérieures tiraient la pile gtk-rs **0.18** (gtk 0.18.2, webkit2gtk 2.0.x, wry 0.55) qui est frappée d'avis RustSec « gtk-rs GTK3 bindings - no longer maintained » (RUSTSEC-2024-0411…0420, visibles dans les logs CI de wry 0.54/0.55, [github.com/tauri-apps/wry](https://github.com/tauri-apps/wry)). Tauri 2.13+ corrige cela (gtk 0.19 / webkit2gtk 3.0).
- **Clarification de numérotation (source vérifiée)** : le *crate Rust* `webkit2gtk` est en **3.0.0** (2026-11-19) et son `webkit2gtk-sys` 3.0.0 cherche via pkg-config la **lib C `webkit2gtk-4.1`** (métadonnées `system-deps` : `name = "webkit2gtk-4.1"`, versions supportées 2.4 → 2.22 — vérifié dans `Cargo.toml` du crate `webkit2gtk-sys` 3.0.0 téléchargé depuis crates.io). Le « 4.1 » d'Ubuntu est donc bien la bonne famille d'API (GTK3 + libsoup3 — [blogs.gnome.org/mcatanzaro, « WebKitGTK API Versions Demystified »](https://blogs.gnome.org/mcatanzaro/2025/04/28/webkitgtk-api-versions/)) ; `webkitgtk-6.0` (GTK4) **n'est pas** utilisé par Tauri 2.

### 4.2 Ubuntu 26.04 « Resolute Raccoon »

- `libwebkit2gtk-4.1-dev` est bien publié pour Resolute (26.04), **version 2.52.6** (main + updates : `2.52.6-0ubuntu0.26.04.2` en updates) — sources : [packages.ubuntu.com/resolute/libwebkit2gtk-4.1-dev](https://packages.ubuntu.com/eu/resolute/libwebkit2gtk-4.1-dev), [Launchpad](https://launchpad.net/ubuntu/resolute/+package/libwebkit2gtk-4.1-dev), [ubuntuupdates.org](https://www.ubuntuupdates.org/package/core/resolute/main/updates/libwebkit2gtk-4.1-0).
- ⚠️ **Bug observé sur Ubuntu 26.04 + WebKitGTK 2.52** : fenêtre blanche / `WebKitWebProcess SIGABRT` rapporté sur `libwebkit2gtk-4.1-0 2.52.3-0ubuntu0.26.04.x` (issue [block/buzz#6339](https://github.com/block/buzz/issues/6339), août 2026). À **valider sur la machine cible** dès le premier build Tauri ; les 2.52.6+ (sécurité/updates) sont en place sur Resolute, ce qui est le point de départ.
- **Dépendances système à installer** (liste officielle Tauri 2, page [Prerequisites → Linux/Debian](https://tauri.app/start/prerequisites/), MàJ 2026-08-20) :
  ```sh
  sudo apt update
  sudo apt install libwebkit2gtk-4.1-dev \
    build-essential curl wget file \
    libxdo-dev libssl-dev \
    libayatana-appindicator3-dev librsvg2-dev
  ```
  - ⚠️ `libxdo-dev` : toujours listé dans la doc officielle, mais la release 2.13.0 déclare « The `linux-libxdo` feature is now a no-op since `muda` no longer has the `libxdo` feature » → devenu **optionnel** avec Tauri 2.13 (garde-le au premier build par prudence, puis retire-le).
  - `libayatana-appindicator3-dev` : nécessaire au **tray** sur les desktops qui passent par AppIndicator (GNOME, Unity/Pop) — cf. §5.3.
  - En complément, pour le **cœur** (hors Tauri) : `pkg-config`, `libudev-dev` (pour `udev`/`libudev-sys`), `libhidapi-dev` **uniquement si** on retient `hidapi` (pas besoin avec `async-hid`, pure Rust), `libsystemd-dev` **uniquement si** on retient le crate `systemd`. ⚠️ incertain : `libudev-dev`/`libsystemd-dev` sont des noms de paquets déduits des libs concernées (standard sur Ubuntu) ; je n'ai pas fait de vérification paquet par paquet sur Resolute (gap mineur).

### 4.3 Features Cargo de `tauri` (2.13.0, vérifié source)

`default = ["wry", "compression", "common-controls-v6", "dynamic-acl", "x11", "dbus"]` :
- `dbus` : « Enables dbus dependency for theme support on Linux. Disable this if you do not need theme support » (doc `lib.rs` du crate 2.13.0) — **ce n'est pas** un mécanisme d'activation ; l'activation se fait côté unit systemd + `zbus` (§5.2).
- `tray-icon` : **pas** dans les defaults → à ajouter explicitement (guide officiel [System Tray](https://v2.tauri.app/learn/system-tray/) : `tauri = { version = "2.0.0", features = ["tray-icon"] }`).
- Sous le capot : `dbus = ["tauri-runtime-wry?/dbus"]`, et `tauri-runtime-wry` `default = ["x11", "dbus"]` avec `dbus = ["tao/dbus"]` (Cargo.toml source 2.13.0 ; crate `tao` 0.38.0 expose la feature `dbus = ["dep:dbus"]` — API crates.io).

## 5. Fonctionnalités Tauri demandées

### 5.1 Autostart

- **`tauri-plugin-autostart` 2.7.0** (2026-10-01) — docs [v2.tauri.app/plugin/autostart](https://v2.tauri.app/plugin/autostart/) : `enable` / `disable` / `is_enabled` ; permissions `autostart:allow-enable`, `autostart:allow-disable`, `autostart:allow-is-enabled`.
- Implémentation Linux : le plugin dépend de **`auto-launch` 0.6** (dépendance visible dans `Cargo.toml` du crate 2.7.0 ; README d'`auto-launch` : « Supports Windows, macOS … and Linux ») → sous Linux, c'est un fichier **`~/.config/autostart/<app>.desktop`** (standard XDG autostart).
- ⚠️ **Limite pour l'architecture HIDra** : un `.desktop` autostart lance le binaire à la connexion mais **n'est pas un service** (pas de relance en cas de crash, pas de redémarrage propre, pas de `Restart=on-failure`). L'architecture cible (démon headless) doit s'appuyer sur un **systemd user service** :
  - unit `~/.config/systemd/user/hidra.service` avec `WantedBy=default.target` (équivalent systemd de l'autostart, persistant) ;
  - le plugin Tauri autostart peut rester utile comme *fallback* ou pour lancer l'UI, mais le socle = user service.
  - L'UI (Tauri) peut gérer l'activation/désactivation du service via `zbus_systemd` (§3.5) au lieu de shell `systemctl`.

### 5.2 Tray (system tray)

- Tauri 2 : feature `tray-icon` + `tauri::tray::TrayIconBuilder` (guide [System Tray](https://v2.tauri.app/learn/system-tray/), MàJ 2026-11-29).
- Implémentation : `muda` 0.22 + `tray-icon` 0.27 avec la feature **`libappindicator`** (Cargo.toml source tauri 2.13.0 : `tray-icon = { version = "0.27", default-features = false, features = ["serde", "libappindicator"] }`) → sous GNOME/Ubuntu, l'icône passe par **AppIndicator/KStatusNotifierItem** : il faut donc `libayatana-appindicator3-dev` (§4.2) et, sur GNOME pur, l'icône n'apparaît que si le porteur (indicateurs) du desktop l'affiche.
- **Piège documenté** (même page du guide Tauri) : « Linux: Unsupported. The event is not emitted even though the icon is shown and will still show a context menu on right click. » → **les événements souris du tray (click/hover/…) sont non supportés sur Linux** ; concevoir le tray comme *menu* (gauche = menu, ou clic = action via le menu), pas comme zone d'événements.
- Permissions Tauri (si le tray est piloté depuis le webview) : permissions core `core:tray:*` — le default set `core:tray:default` (vérifié dans `permissions/tray/autogenerated/reference.md` du crate tauri 2.13.0) inclut `allow-new`, `allow-set-menu`, `allow-set-icon`, `allow-show-menu`, etc. Si le tray est créé 100 % côté Rust (`setup`), aucune capability n'est nécessaire.

### 5.3 Lancement de l'UI à la demande (activation)

Trois mécanismes complémentaires, tous cités :

1. **Single instance + hand-off D-Bus** — `tauri-plugin-single-instance` 2.5.5 : « On Linux the Single Instance plugin uses DBus … the first instance publishes a service to DBus (`org.<identifier>.SingleInstance`, identifier avec `.`/`-` remplacés par `_`) ; les instances suivantes envoient leurs arguments puis sortent. » (docs [v2.tauri.app/plugin/single-instance](https://v2.tauri.app/plugin/single-instance/), MàJ 2026-11-25 ; source [platform_impl/linux.rs](https://github.com/tauri-apps/plugins-workspace/blob/v2/plugins/single-instance/src/platform_impl/linux.rs) : connexion `zbus`, interface `org.SingleInstance.DBus`). Aucun JS API → pas de capability requise (docs). C'est le mécanisme naturel pour « cliquer dans le tray / relancer le binaire → focaliser l'UI déjà ouverte ».
2. **Activation D-Bus « activator » du démon** (le pattern demandé dans le ticket) :
   - le cœur expose une interface D-Bus avec `zbus` (`#[zbus::interface]`, ex. `net.netauratech.hidra1` / objet `/net/netauratech/hidra1`), l'unit systemd dédie la section `[D-Bus]` ( `Name=…` ) ;
   - le client (tray ou UI) appelle `zbus::fdo::DBusProxy::start_service_by_name(« … »)` (méthode vérifiée dans la doc [DBusProxy](https://docs.rs/zbus/latest/zbus/fdo/struct.DBusProxy.html)) → systemd démarre le démon si il n'est pas là, puis le client se connecte. C'est l'équivalent d'`Activator` d'Activator/`open` sans dépendre de GNOME Shell.
   - ⚠️ **Gap (honnête)** : il n'existe pas de plugin Tauri officiel « D-Bus activation » ; la feature `dbus` de Tauri 2 sert au *thème* (§4.3). Le pattern ci-dessus est celui usuel en desktop Linux (unit + `DBusActivatable=true` dans le `.desktop` + `start_service_by_name`), mais je n'ai pas de doc Tauri le décrivant — à valider par un prototype au build.
3. **Activation de sa propre fenêtre** (une fois l'UI ouverte depuis le tray) : protocole **`xdg-activation-v1`** (staging, inclus dans `wayland-protocols` 0.32.13 — vérifié dans `protocols/staging/xdg-activation`), sans lequel une fenêtre créée depuis un clic tray peut rester au 2e plan sur certains compositors.

### 5.4 Permissions / capabilities Tauri nécessaires

Modèle de sécurité Tauri 2 : les commandes JS sont bloquées par défaut, on les autorise par **capabilities** (`src-tauri/capabilities/*.json`). Pour HIDra (UI qui pilote le démon via les commandes Rust, pas via JS) :

- `core:tray:allow-new`, `core:tray:allow-set-menu`, `core:tray:allow-set-icon`, `core:tray:allow-show-menu` (+ `core:tray:allow-set-visible`…) si le tray est pilotable depuis le webview — sinon rien (tray 100 % Rust).
- `core:window:allow-show`, `core:window:allow-set-focus` (si la logique « montrer la fenêtre » est pilotée JS).
- `autostart:allow-enable` / `autostart:allow-disable` / `autostart:allow-is-enabled` (docs plugin).
- `global-shortcut:allow-register`/`allow-unregister`/`allow-is-registered` (docs plugin) — **mais** ⚠️ voir §6 (X11 only).
- Pas de capability pour `single-instance` (pas d'API JS — docs).
- ⚠️ La doc Tauri insiste : « By default all potentially dangerous plugin commands and scopes are blocked » (pages plugins) → lister explicitement, pas de wildcard.

## 6. Pièges connus (Wayland, tray, droits)

1. **Tray GNOME** : icône via AppIndicator/KStatusNotifierItem (`libappindicator` de `tray-icon`/`muda`) ; sur GNOME sans porteur d'indicateurs, rien ne s'affiche. Événements souris du tray **non supportés sur Linux** (doc Tauri, §5.2). → Concevoir le tray comme menu ; prévoir le cas « icône invisible » dans l'UX (bouton de démarrage via `.desktop` / D-Bus).
2. **Fenêtre invisible au lancement** : (a) window créée depuis le tray sans activation → reste au 2e plan → utiliser `xdg-activation-v1` (§5.3-3) ; (b) ⚠️ **WebKitGTK 2.52 sur Ubuntu 26.04** : rapports de fenêtre blanche / `WebKitWebProcess SIGABRT` sur 2.52.x (issue [block/buzz#6339](https://github.com/block/buzz/issues/6339)) → tester très tôt sur Resolute avec 2.52.6, conserver le retour XWayland en plan B de dépannage.
3. **Focus fenêtre Wayland** : `ext-foreign-toplevel-list` sans événement de focus ; **non offert par Mutter (GNOME) et KWin** selon les tables de support ([wayland.app](https://wayland.app/protocols/ext-foreign-toplevel-list-v1), [lordos.org](https://lordos.org/wayland-protocols-table/)) → fallback AT-SPI (`atspi` 0.30.0) sur GNOME, `wlr-foreign-toplevel-management` (à scanner manuellement) sur wlroots. **C'est le point le plus incertain de la stack** — à prototype au build (⚠️).
4. **Droits devices (rootless)** :
   - `hidraw` : règle udev par VID/PID (Logitech `046d`) — modèle Solaar déjà dans le repo (`Solaar/rules.d/42-logitech-unify-permissions.rules`, `TAG+="uaccess"`).
   - `uinput` : accès écriture `/dev/uinput` → `KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"` (même fichier Solaar). ⚠️ Sur Ubuntu, l'alternative « groupe `input` + `MODE`/`GROUP` » (style plus ancien, `plugdev`) existe mais est moins propre ; `uaccess` est la voie moderne (wiki Arch « Device tags », RFE systemd#38991).
   - Pas de `modprobe`/root requis si `hidraw` et `uinput` sont déjà présents (modules classiques) ; installer l'unit **en tant que user service** (pas de `sudo` au runtime), mais la *règle udev* elle-même va dans `/etc/udev/rules.d/` → nécessite root une seule fois à l'installation (ou polkit) — **incontournable**, à documenter.
5. **Raccourcis globaux** : `global-hotkey` 0.10.0 = « Linux (X11 Only) » (README) → le plugin `tauri-plugin-global-shortcut` ne marche pas sur Wayland pur. Si des raccourcis globaux sont demandés par l'UI, solution par compositeur (ex. portails/protocoles wlroots, ou config GNOME) — à décider séparément (⚠️ hors périmètre de ce volet).
6. **Pile gtk-rs 0.18** : rester sur Tauri ≥ 2.13 pour éviter les avis RUSTSEC-2024-041x sur la pile webview (§4.1).
7. **D-Bus session pour le user service** : le systemd `--user` de l'utilisateur a bien accès au session bus (contrainte classique : ne pas lancer le démon hors session graphique avant que le bus existe) — ⚠️ incertain sur les détails de session « lingering » sur Resolute (pas de source vérifiée) ; vérifier au build.

## 7. Stack recommandée (résumé)

```
Rust : 1.100.x stable (rustup) — couvre MSRV max requis (1.92 pour tauri 2.13)

Cœur (démon headless, tokio) :
  async-hid        0.5.3      # HID raw UBS (pure Rust, hidraw) — alt. : hidapi 2.6.7
  evdev            0.13.2     # uinput (virtual devices) + lecture evdev
  udev             0.9.3      # hotplug devices (libudev)
  zbus             6          # D-Bus : interface du démon + start_service_by_name (activation)
  zbus_systemd     0.26201.0  # piloter le user service sans shell (pure Rust)
  (systemd        0.11.1     # optionnel : sd_notify/journal si zbus_systemd ne suffit pas
  #                  — LGPL-2.1, binding libsystemd)
  wayland-client   0.31.15    # + wayland-protocols 0.32.13 (features: client, staging)
  atspi            0.30.0     # fallback focus GNOME (AT-SPI2 via zbus)

UI (Tauri 2) :
  tauri            2.13.0     # features: ["tray-icon"] (defaults : wry, x11, dbus, …)
  tauri-plugin-autostart       2.7.0     # .desktop XDG (fallback/complément)
  tauri-plugin-single-instance 2.5.5     # nom D-Bus org.<id>.SingleInstance (zbus)
  # tauri-plugin-global-shortcut 2.4.1  # ⚠️ X11-only sur Linux — à éviter sur Wayland

Système (Ubuntu 26.04 Resolute) :
  libwebkit2gtk-4.1-dev  (2.52.6), build-essential, libssl-dev,
  librsvg2-dev, libayatana-appindicator3-dev, [libxdo-dev — no-op depuis tauri 2.13],
  pkg-config, libudev-dev ; libhidapi-dev (si hidapi) ; libsystemd-dev (si crate systemd)
  + règle udev Logitech 046d + uinput uaccess (modèle : Solaar/rules.d/42-logitech-unify-permissions.rules)
```

## 8. Points ⚠️ et gaps (synthèse)

**⚠️**
- Focus Wayland : pas d'événement `focused` dans `ext-foreign-toplevel-list` ; Mutter et KWin ne l'offrent pas (tables wayland.app / lordos.org) ; fallback AT-SPI désactivable par l'utilisateur ; `wlr-foreign-toplevel-management` absent du crate `wayland-protocols` (scan XML manuel requis).
- WebKitGTK 2.52.x sur Ubuntu 26.04 : SIGABRT/fenêtre blanche rapportée (2.52.3) — à valider sur Resolute avec 2.52.6.
- Tray Linux : événements souris non supportés (doc Tauri) ; visibilité GNOME dépend du porteur d'indicateurs.
- `tauri-plugin-global-shortcut` : X11 only sur Linux (README global-hotkey).
- `zbus_systemd` : couverture du bus *user* (vs system) non vérifiée dans les docs lues — à confirmer au build.
- `libudev-dev` / `libsystemd-dev` : noms de paquets supposés (standards Ubuntu), non vérifiés paquet par paquet sur Resolute.

**Gaps (indécidables avec les sources consultées)**
- Pas de plugin Tauri officiel « D-Bus activator » : le pattern unit `[D-Bus]` + `DBusProxy::start_service_by_name` est le chemin standard desktop, mais sans doc Tauri dédiée → à prototyper.
- KWin (Ubuntu 26.04) : support effectif de `ext-foreign-toplevel-list` non tranché (sources contradictoires) → à tester sur machine.
- Comportement exact du daemon systemd user + bus de session en mode « lingering » sur Resolute : non vérifié.
- Exclusivité d'ouverture `hidraw` entre le démon HIDra et d'autres clients (Solaar, etc.) : comportement kernel connu (un seul `O_RDWR`) mais non testé ici — à valider avec du matériel (volet A/B du ticket R1).
