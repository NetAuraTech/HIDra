# R2 — Per-device feature map : G915, G502 X Plus, PRO X (G HUB comme référence)

Ticket de recherche #4 (R2) — carte wayfinder HIDra. Date : 2026-11-30.

**Question.** Pour chaque device de la machine, quelle est la liste exacte des
fonctionnalités exposées par G HUB (référence produit Logitech), et laquelle est
réellement faisable en HID++ 2.0 brut sur Linux — device par device, chaque
affirmation remontée à sa source primaire. Périmètre v1 d'initiation rappelé :
remappage touches/boutons, macros simples, profils par application (switch au focus
+ profil par défaut), paramètres device, profils embarqués si R/W possible ;
**éclairage hors périmètre** ; texte injecté et liaison par-fenêtre hors v1.

**Méthode et sources.** Base : `docs/research/r1-A-ubs-protocol.md` (R1-A, ne pas
re-découvrir le protocole). Matière première : le dump Solaar réel de la machine
(`docs/research/assets/solaar-show-2026-11-30.txt` — G915 37 features, G502 X Plus 32,
PRO X 7), le code local cloné (`Solaar/lib/logitech_receiver/**`,
`OpenLogi/crates/openlogi-hidpp/src/feature/**` — lecture seule), les dumps d'archives
`Solaar/docs/devices/**`, la référence de protocole mtaelp (g502-hub-windows,
`docs/protocol.md`, lu le 2026-11-30, sources pinnées en dedans), le QSG officiel G915
(logitech.com) et les revues produit (PCMag) pour la surface G HUB. Convention :
`chemin/fichier:fonction` pour le code local, URL pour le web, `⚠️ incertain` si
divergent, `GAP` si indécidable faute de source primaire.

## 0. Vue d'ensemble

| Device | PID / wpid | Transport (machine) | Features HID++ | Éclairage | Périmètre v1 HIDra (résumé) |
|---|---|---|---|---|---|
| G915 | `046d:C33E` / 407C | câble USB (hidraw16) | **37** (dump machine L189) | 8071/8081 — hors périmètre | remap G-keys + host, params (luminosité, polling, batterie, hosts, game mode), profils on-board R/W, profils par app (host) |
| G502 X Plus | `046d:C095` / 4099 | dongle Lightspeed C53A (hidraw13 → slot 1, hidraw18) | **32** (dump machine L38) | 8071 V2/8081 — hors périmètre | DPI, polling, batterie, **remap boutons via 0x8110**, HiRes wheel, profils on-board R/W, profils par app (host) |
| PRO X Wireless | `046d:0ABA` | câble USB (hidraw20) + dongle C541 présent (slot vide) | **7** (dump machine L125) | — | **plafond : EQ 8310 + sidetone 8300** (+ batterie 1F20, power mgmt) ; tout le reste de G HUB est hors portée HID++ (§3.2) |

Transports et accessibilité rootless : voir R1-A §0.2 et §4 (udev rule
`Solaar/rules.d/42-logitech-unify-permissions.rules`, conflit `hid-logitech-dj` sur
C541/C545, index 0xFF en direct). Pas de redite ici.

⚠️ incertain — **état des links au moment du dump** : le PRO X apparaît aussi bien sur
le dongle C541 (« Device not found » slot 1) que comme device USB direct 0ABA ; le
C53A a « 2 paired out of 1 » (l'un des appariements est le PowerPlay, cf. dump archive
`Solaar/docs/devices/Lightspeed Receiver C53A.txt` : « Seen as part of a G PowerPlay
Wireless Mouse Pad with a Candy companion chip paired a number 7 »). Le canal écriture
C53A → G502 X Plus est prouvé (settings « (saved) » exercés, R1-A §3, ticket #7).

---

## 1. G915 — clavier `046d:C33E`, wpid 407C, HID++ 4.2

### 1.1 Ce que G HUB expose (référence)

Surface G HUB du G915, croisée entre le QSG officiel (logitech.com, « G915 — Wireless
RGB Mechanical Gaming Keyboard », QSG PDF : 5 G-keys programmables, 3 profils on-board
*« downloaded into the G915 through G HUB software, accessed by selecting M1, M2, or M3
when the keyboard is in Onboard mode »*, brightness, Game Mode, media controls,
battery) et le dump machine (37 features, `solaar-show-2026-11-30.txt` L174-268) :

| Fonction G HUB | Présence firmware | Source |
|---|---|---|
| 5 G-keys (remap + macros) | `GKEY {8010}` V0 (dump L227) | dump machine L227 ; QSG |
| M-keys M1–M3 + MR (profils on-board + LED) | `MKEYS {8020}`, `MR {8030}` (dump L230-235) | dump machine L230-235 ; QSG |
| 3 profils on-board (téléchargés par G HUB, switch M1/M2/M3 en mode Onboard) | `ONBOARD PROFILES {8100}` V0, mode On-Board (dump L239-242) | QSG ; dump machine L239-242 |
| Luminosité rétroéclairage | `BRIGHTNESS CONTROL {8040}` V0 (dump L236-238, value 50) | dump machine L236-238 |
| Polling 1000 Hz (1/2/4/8 ms) | `REPORT RATE {8060}` V0 (dump L243-246, 1 ms) | dump machine L243-246 |
| 2 hôtes (Lightspeed + Bluetooth), nom d'hôte, switch | `CHANGE HOST {1814}` V1, `HOSTS INFO {1815}` V1 (dump L207-211, host 0 = « aymeric-fixe ») | dump machine L207-211 |
| Game Mode (désactiver touches) | `KEYBOARD DISABLE BY USAGE {4522}` V0 (dump L225) | dump machine L225 |
| Batterie | `BATTERY VOLTAGE {1001}` V3 (dump L205-206 : 98 % 4160 mV FULL) | dump machine L205-206 |
| RGB (effets, per-key) | `RGB EFFECTS {8071}`, `PER KEY LIGHTING V2 {8081}` (dump L212-219) | **hors périmètre HIDra** |
| Profils par application, remap arbitraire, macros par app | host-side (G HUB réécrit l'état device au focus) | pas de feature HID++ dédiée ; voir §1.2 |
| Statistiques (frappes, WPM) | event `analyticsKeyEvents` non documenté | **GAP** (R1-A §1.1) |

### 1.2 Faisabilité par fonction (HID++ brut)

| Fonction v1 | OK | Feature / fn | Détail & source |
|---|---|---|---|
| Batterie (affich + notification) | ✅ | `1001` V3 — read : `BATTERY VOLTAGE` addr 0x00 | Décodage mV → % = **estimation par table** (`Solaar/lib/logitech_receiver/hidpp20.py:decipher_battery_voltage` L2207 + `estimate_battery_level_percentage` L2280, R1-A §1.1) ; notification push addr 0x00 (`notifications.py` L267-271) |
| Luminosité (R/W) | ✅ | `8040` fn 0x10 read / 0x20 write ; info fn 0x00 (max/min/steps/on_off) | `settings_templates.py:BrightnessControl` L3132-3201 (range lu via fn 0, snap aux « halving marks ») ; valeur machine = 50 |
| Polling (R/W, 1/2/4/8 ms) | ✅ | `8060` fn 0x00 (bitmap) / 0x10 (read) / 0x20 (write) | `settings_templates.py:ReportRate` L592-622 (bitmap fn 0, bit n = (n+1) ms) ; OpenLogi `feature/report_rate.rs` (R1-A §1.2). ⚠️ en mode on-board, le taux du profil 8100 a la main (R1-A §1.2, mtaelp §5.1 : libratbag n'écrit 8060 que sans 8100) |
| Remap G-keys (par app, host-side) | ✅ | déroutement `8010` fn 0x20 (write 0x01/0x00) → notification `1B04` addr 0x00 (4 CIDs BE16) → injection `uinput` côté host | `settings_templates.py:DivertGkeys` L673-686 (« Make G and M keys send HID++ notifications ») ; notification décodée `notifications.py` L364-377 (`REPROG_CONTROLS_V4` addr 0x00 : `cid1..cid4` u16 BE) ; R1-A §1.2-1.3. **À re-pousser à chaque ré-enumeration** : le firmware repasse seul en mode on-board (R1-A §1.2, « le clavier revient seul en mode on-board après chaque ré-enumeration USB ») |
| Macros simples sur G-keys (host-side) | ✅ | même déroutement 8010 + séquence `uinput` (touches/clics + délais) — aucun contenu macro côté device requis | le scope « macros simples (séquences touches/clics + délais) » se fait **host-side** ; le format macro device existe mais est le contenu des profils 8100 (§1.2 ligne profils) |
| Profils on-board (3) — lecture | ✅ | `8100` fn 0x00 (info) + fn 0x50 (memory read 16 o) ; active : fn 0x40 | `hidpp20.py:OnboardProfiles.from_device` L1662, `get_profile_headers` L1639, `read_sector` L1699 ; format clavier G915 = `PROFILE_TYPE_G915 0x04` (libratbag `src/hidpp20.c` L1817, accepté par `validate` L2238-2242 ; mtaelp §3.2 « 4 \| G915, G502 X wired c099 ») |
| Profils on-board — écriture (download G-HUB-like) | ✅ (valider matériellement) | fn 0x60 (addr write) → 0x70 (chunks 16 o) → 0x80 (end) ; CRC **CCITT** sur secteur moins 2 o | **Établi (code, deux implémentations concordantes)** : libratbag `hidpp20_onboard_profiles_write_sector` L2015-2053 + `hidpp_crc_ccitt` (R1-A §1.2) ; Solaar `write_sector` L1718-1728 + `write` L1730. En production : piper/ratbag écrit les macros G-keys du G915 câblé (R1-A §1.2, unix.stackexchange.com/questions/705559, piper #714). ⚠️ à valider par un cycle écriture→lecture sur notre C33E avant activation (aucune spec publique 0x8100 — mtaelp §9.10) |
| Sélecteur de profil on-board (fn 0x30) + mode on-board/host (fn 0x10/0x20) | ✅ (host mode ⚠️) | `8100` fn 0x10 set mode (1 = On-Board, 2 = Host), fn 0x20 get, fn 0x30 set current, fn 0x40 get current | `settings_templates.py:OnboardProfiles.rw_class` L558-578 ; `hidpp20.py:set_onboard_mode`/`get_onboard_mode` L2114-2123. ⚠️ quirk Solaar : le mode host « borks the function keys on the G915 TKL » (comment `settings_templates.py` L613-614 ; `Solaar/CHANGELOG.md` 1.0.4) — à tester sur le full-size C33E |
| Game Mode (désactiver touches par usage) | ✅ | `4522` — Solaar « disable keys by usage » | `settings_templates.py` (usage-based disable) ; dump machine L225 ; R1-A §1.2 |
| Hosts : lire/renommer ; switch = bouton physique | ✅ (lecture + renommage) ; switch déjà hardware | `1815` fn 0x00 (liste) / fn 0x40 (write name) ; `1814` fn 0x00 (current) | `hidpp20.py:get_host_names` L2064, `set_host_name` L2090 (R1-A §1.2) ; machine : host 0 « aymeric-fixe », host 1 vide |
| Remap « arbitraire » de touches standards (HID++) | ❌ | absent : pas de `FULL_KEY_CUSTOMIZATION {1B05}`, `1B04` n'expose que **2** contrôles (Host Switch 1/2, dump L262-268) | R1-A §1.2 « le remap arbitraire de toutes les touches par HID++ n'existe pas sur ce firmware ». **Conséquence v1** : le remap de touches standards se fait **host-side** (evdev + uinput), comme pour n'importe quel clavier — dans le périmètre (« remappage de touches »), mais pas via HID++ |
| Statistiques (frappes/WPM) | ❌ | event `analyticsKeyEvents` (1B04 addr 0x20) format non documenté | **GAP** (R1-A §1.1 ; `notifications.py` L373-375 log-only) |
| RGB / per-key | — hors périmètre | `8071` V0, `8081` V2 (dump L212-219) | géré via Signal RGB (décision d'initiation) |

**Synthèse G915** : tout le périmètre v1 est faisable. Le seul mécanisme HID++
spécifique au clavier est le **déroutement 8010** (G+M keys → notification 1B04 →
uinput) ; le reste est soit des paramètres simples (8040/8060/4522/1814-1815), soit du
contenu de profil 8100 (macros/lieux G-keys, persistant par device et par M-slot).
Les profils **par application** (switch au focus) sont une abstraction host-side de
HIDra : N profils host qui poussent (luminosité, polling, remap G-keys, jeu de
macros) au focus — G HUB fait exactement cela côté Windows.

---

## 2. G502 X Plus — souris `046d:C095`, wpid 4099, HID++ 4.2, via dongle C53A

### 2.1 Ce que G HUB expose (référence)

Surface G HUB de la G502 X Plus (11 boutons programmables, 5 niveaux de DPI jusqu'à
25600, DPI shift, switch profil, wheel, polling 1000 Hz, 5 profils on-board, RGB,
batterie Lightspeed), croisée avec le dump machine (32 features,
`solaar-show-2026-11-30.txt` L15-112) et la famille G502 documentée par mtaelp
(`docs/protocol.md`, sections pinnées libratbag/cvuchener/omalogi) :

| Fonction G HUB | Présence firmware | Source |
|---|---|---|
| DPI (5 niveaux, jusqu'à 25600, step 50) + DPI actuel | `ADJUSTABLE DPI {2201}` V2 (dump L63-65 : saved 850, live 2400) | dump machine ; mtaelp §6.1 (fn 0x10 list, 0x20 read, 0x30 set, encodage de range `0xE032` = step 50) |
| DPI shift (sniper) / prev / next / cycle | bindings `90 xx` dans les profils 8100 ; `getCurrentDpiIndex`/`setCurrentDpiIndex` = fn 0x0B/0x0C de 8100 | mtaelp §3.1 (fn 11/12), §3.7 (codes 0x07 shift, 0x03 next, 0x04 prev, 0x05 cycle, 0x08/09/0A profils, 0x0B G-Shift) ; ⚠️ « they only work in onboard mode » (mtaelp §3.10) |
| Polling 1000 Hz | `REPORT RATE {8060}` V0 (dump L90-93, 1 ms) | dump machine ; R1-A §3 |
| 11 boutons (L/R/M, Back, Forward, G6–G9, tilt L/R) | **pas** de `1B0x` dans le dump → boutons gérés firmware ; voir 0x8110 §2.3 | dump machine (absent de la liste 32) ; OpenLogi issue #392 cité par mtaelp §7.1 (« the G502 exposes no ReprogControls feature at all … G-series keep their button map in onboard profile flash ») |
| Wheel : résolution fine, inversion, tilt | `HIRES WHEEL {2121}` V0 (dump L66-77 : multiplier 8, ratchet, high-res mode) | dump machine ; `settings_templates.py` L471-501 (inversion 0x04, résolution 0x02, diversion 0x01, fn 0x10 read / 0x20 write) |
| 5 profils on-board | `ONBOARD PROFILES {8100}` V0 (dump L85-88 : mode On-Board, saved Disabled / live Profile 1) | dump machine ; format 5 attendu (§2.2) |
| Batterie Lightspeed | `UNIFIED BATTERY {1004}` V3 (dump L61-62 : 86 % discharging) | dump machine ; décodage `hidpp20.py:decipher_battery_unified` (R1-A) |
| RGB (pattes de roue A–H) | `RGB EFFECTS {8071}` V2, `PER KEY LIGHTING V2 {8081}` V2 (dump L78-84) | **hors périmètre** |
| Profils par application, macros par bouton, remap | host-side G HUB → remap device = écriture 8100 +/ou spy 8110 | §2.2-2.3 |
| SmartShift / free-spin | **absent** : pas de `SMART_SHIFT {2110}` ni `SMART SHIFT ENHANCED` dans le dump | dump machine (32 features) — la roue X est ratchet high-res uniquement |

⚠️ incertain — **incohérence d'état dans le dump** : « Profils embarqués (saved):
Disabled » mais live « Profile 1 » (L87-88). La valeur (saved) persistée par Solaar
précède l'état réel ; ne pas prendre « saved » comme vérité.

### 2.2 Faisabilité par fonction (HID++ brut)

| Fonction v1 | OK | Feature / fn | Détail & source |
|---|---|---|---|
| DPI (R/W, presets 0–4 + actuel) | ✅ | `2201` fn 0x10 (list BE16, terminée `0000`, encodage range bit13-15 = `111`), fn 0x20 (read, echo `dpi,default`), fn 0x30 (write `sensor,dpi`) | `settings_templates.py:produce_dpi_list` L1035-1058 + `AdjustableDpi` L1061-1085 ; OpenLogi `feature/adjustable_dpi.rs` ; mtaelp §6.1. ⚠️ **en mode on-board, setSensorDpi est temporaire** : le chargement du profil ou un bouton DPI réapplique la table du profil — libratbag n'appelle jamais 0x30 si 8100 existe, il édite les bytes 3-12 du secteur (mtaelp §6.1, §8.1.2) |
| Presets DPI + shift/prev/next (device-side) | ✅ (via 8100) | table DPI du profil (5 × u16 LE à l'offset 3 du secteur) + `8100` fn 0x0B/0x0C (current DPI index, 0-based) + bindings `90 07/03/04/05` | mtaelp §3.6 (offsets : byte 0 rate, 1 default idx, 2 shift idx, 3..12 DPI LE16), §3.7 (codes spéciaux), §3.10 (fn 0x0B/0x0C, « only work in onboard mode ») |
| Polling (R/W) | ✅ | `8060` fn 0x00/0x10/0x20 | comme §1.2 ; dump machine 1 ms. Même réserve « on-board a la main » (mtaelp §5.1) |
| Batterie | ✅ | `1004` V3 addr 0x00 (push + pull) | dump machine 86 % ; `notifications.py` `UNIFIED BATTERY` (R1-A §1.3) |
| HiRes wheel (résolution/inversion) | ✅ | `2121` fn 0x10/0x20 (bit 0x02 résolution, 0x04 inversion) | `settings_templates.py` L471-490 ; dump machine « High resolution mode », multiplier 8 |
| Boutons L/R/M/Back/Forward — remap par app | ✅ (host) | événements **evdev** normaux : `BTN_LEFT/RIGHT/MIDDLE/SIDE/EXTRA` ; seuls 2 boutons émettent en input (BTN_SIDE 275, BTN_EXTRA 276 — fait établi du ticket) ; les 5 « standards » du c08b passent aussi par evdev (layout §3.7 mtaelp) → remap host-side evdev+uinput, aucun HID++ requis | fait établi ticket #4 (contexte) ; `STANDARD_BUTTONS` OpenLogi `crates/openlogi-core/src/binding/gaming.rs` L120-130 (« the OS hook remaps » les 5 premiers) |
| Boutons firmware-only (G6–G9, tilt) — capture | ✅ | `MOUSE BUTTON SPY {8110}` — §2.3 | dump machine L89 |
| Boutons firmware-only — remap persistant (on-board) | ✅ (valider) | écriture des bindings des secteurs 8100 (`80 01 mask` bouton, `80 02 mods key`, `90 xx` spécial, `0x0?` macro) | encodage complet mtaelp §3.7 (table byte0/1/2/3 + codes 0x90 0x00-0x11) ; écriture §3.4 (fn 0x60/0x70/0x80 + CRC) ; ⚠️ **read-modify-write obligatoire** : libratbag écrase la table G-Shift (+96..159) et d'autres bytes (mtaelp §8.1.4) — HIDra doit préserver verbatim les bytes inconnus, à l'omalogi |
| Profils on-board — lecture/écriture/sélection | ✅ (écriture : valider) | fn 0x00 info, 0x50 read, 0x30 set current (BE16 secteur), 0x40 get current, 0x60/0x70/0x80 write + CRC CCITT | R1-A §1.2-§3 (mécanique établie, deux implés concordantes) ; ⚠️ **format** : mtaelp §3.2 attribue **5** à la « G502 X PLUS » (libratbag `PROFILE_TYPE_G502X 0x05`, `src/hidpp20.c` L1818) alors que R1-A §3 évoquait 3 pour la X « via dongle » — **trancher à la runtime** en lisant le byte 1 de fn 0x00 (dump archive `Solaar/docs/devices/G502 X C099.txt` : « 01 04 01 05 02 0B 10 00 FF 0A 01 » = format 4, 5 profils, 11 boutons, 16 secteurs de 255 o, layout 0x0A) ; le dump machine 4099 n'imprime pas l'info raw |
| Mode host (0x8100 fn 0x10 = 2) | ✅ | « Only generic button events are sent according to the mapping from IMouseButtonSpy. Current profile or DPI index cannot be set … events will not be sent » | cvuchener cité par mtaelp §3.1 ; OpenLogi `onboard_profiles.rs` (`OnboardMode::Host = 2`, « report rate is only writable here ») |
| Macro par bouton (on-board) | ✅ (valider) | pointeur de macro `0x0?` (memType/page/offset) vers pages de macro (format 1 : `40` DELAY u16, `41/42` BTN down/up u16 BE, `43/44` KEY press/release, `45/46` consumer, `60` JUMP 5 o, `FF` END — obligatoire) | mtaelp §3.8 (table opcodes + règles de placement : pages après les profils, CRC 2 o par page, pas de jump conditionnel) ; libratbag `src/hidpp20.h` L854-876 (R1-A §1.2). ⚠️ ⚠️ le JUMP est 5 o chez cvuchener, 3 o chez libratbag — mtaelp tranché : « trust cvuchener » (libratbag n'écrit jamais de macros) |
| Macros host-side (par app) | ✅ | capture 8110 + séquence uinput | comme G915, mais la source d'événements des boutons firmware-only est le spy, pas evdev |
| RGB | — hors périmètre | `8071` V2/`8081` V2 (dump L78-84) | Signal RGB |
| Free-spin / SmartShift | ❌ | feature absente du dump | §2.1 |

### 2.3 MOUSE BUTTON SPY (0x8110) — le mécanisme de remap des boutons firmware-only

**Pourquoi il est nécessaire.** La G502 X n'expose **aucun** feature `1B0x`
(Reprog Controls) : « the G502 exposes no ReprogControls feature at all … G-series
keep their button map in onboard profile flash » (OpenLogi #392, cité mtaelp §7.1).
Les boutons non standards (G6–G9, tilt) n'émettent **rien** en evdev (fait établi :
seuls BTN_SIDE/BTN_EXTRA sortent de la couche input) et le firmware les exécute lui-même
(DPI shift, cycle de profil). Le spy est le seul canal qui les rend visibles depuis un
host Linux.

**Le protocole (0x8110 V0)** — OpenLogi `crates/openlogi-hidpp/src/feature/mouse_button_spy.rs`
(implémentation vérifiée « checked on a G502 LIGHTSPEED », source cvuchener/hidpp),
confirmé par mtaelp §7.2 (cvuchener `IMouseButtonSpy.h/.cpp`, libratbag #1831) :

| fn | Nom | Requête | Réponse |
|---|---|---|---|
| 0x00 | getMouseButtonCount | — | `count` (≤ 16) |
| 0x01 | startMouseButtonSpy | — | ack |
| 0x02 | stopMouseButtonSpy | — | ack |
| 0x03 | getMouseButtonMapping | — | `m0..m(n-1)` : 1 byte par slot, 0 = désactivé, 1-16 = n° de bouton HID émis en host mode |
| 0x04 | setMouseButtonMapping | `m0..m(n-1)` (≤ 16) | ack — ⚠️ layout byte non vérifié sur hardware (mtaelp §9.4) |

**Événement** (notification non sollicitée, swid 0, feature index du spy) :
`11 FF <idx> 00 maskHi maskLo …` — **masque u16 BE des boutons physiquement maintenus**
(bit i = slot i, ordonne 1-based i+1). Diff des masks successifs = press/release ;
plusieurs changements peuvent arriver dans un même report (mtaelp §7.2 ; décodage
`mouse_button_spy.rs:MouseButtonSpyEvent::decode` L44-50). La rotation de la roue n'est
**pas** dans le spy (elle vient de l'interface pointer, mtaelp §7.2 / libratbag #1831).

**Sémantiques critiques** (cvuchener, cité mtaelp §7.2 ; OpenLogi `spy.rs` L28-50) :

1. **On-board mode** : le spy « stream » normalement sans changement de mode, mais le
   firmware **continue d'exécuter** ses actions (DPI shift, cycle profil) — le spy est
   un **tap** ; il ne supprime rien. Pour capturer **sans** effet firmware : host mode
   (8100 fn 0x10 = 2), où « the remapping [du spy] applies » et les boutons non
   mappés se taisent. Vérifié sur G502 X PLUS par le fork CharlieMc0/OpenLogi PR #1.
2. **Le mapping est remis à zéro au (re)branchement** — re-appeler start (et set
   mapping) à chaque connexion (mtaelp §7.2 ; OpenLogi `write/button_spy.rs` : le
   watch refuse une souris déjà en host mode — « belongs to the program that switched
   it » — et la rend en on-board à l'arrêt).
3. ⚠️ **EVIOCGRAB** : un grab evdev sur le nœud « kbd » qui partage l'interface HID
   (interface 1 sur les câblés de la famille, c08b) rend les lectures hidraw stale ou
   vides (libratbag #1831, cité mtaelp §7.2) — contrainte d'architecture HIDra
   (un seul propriétaire de l'interface).
4. ⚠️ start obligatoire ? #1831 (c08b) : les événements « arrivent automatiquement »
   (le probe de fn 1 **était** le start) ; un MX518 n'émet qu'après start explicite.
   **Règle retenue : toujours fn 0x01 au boot, fn 0x02 à la sortie** (comportement
   OpenLogi, mtaelp §7.2).

**Qui l'implémente (code à citer) :**

- **Solaar** : ne l'implémente **pas** — `MOUSE_BUTTON_SPY = 0x8110` existe seulement
  comme constante (`lib/logitech_receiver/hidpp20_constants.py:161`), aucune
  notification traitée, aucun setting (grep négatif). Solaar « rebind » la G502 via
  l'écriture de profils YAML 8100 (mtaelp §7.1, issues Solaar #2914/#3316/#3182).
- **OpenLogi** (fork de `lus/logy`) : implémentation complète du feature
  (`feature/mouse_button_spy.rs`, fn 0-4 + event) **et** une orchestration
  diagnostique `crates/openlogi-device/src/write/button_spy.rs` : `ButtonSpyWatch`
  passe la souris en host mode si 8100 est présent (sinon « the spy runs as the mouse
  is »), diffuse les masks, et restaure on-board au stop (« a mouse left in host mode
  keeps its unmapped buttons silent »).
- **Cartographie slot→bouton** : OpenLogi ne a des layouts que pour G502 LIGHTSPEED
  (407f, 11 slots) et G903 (04087) — `binding/gaming.rs` L73-112, `LAYOUTS` L132.
  **Pour la G502 X Plus (4099) : aucun layout nulle part** — le test du même fichier
  `assert_eq!(GamingLayout::for_model_key("04099"), None)` (L346) le prouve. Le
  mapping c08b (11 slots : L/R/M/Back/Forward, G6=DPI-shift, G7=DPI−, G8=DPI+,
  G9=cycle profile, tilt R, tilt L — mtaelp §3.7 table + libratbag #1473) est la
  référence de famille la plus proche, mais **la G502 X Plus doit être cartographiée
  sur la machine** (fn 0x00 count + fn 0x03 mapping + test physique) avant v1.
  ⚠️ Ce travail n'existe dans aucun projet consulté — c'est un gap de data, pas de
  faisabilité.

**Recevoir + rerouter (recette v1)** : start spy → diff du masque → pour chaque
press/release : si le bouton est remappé par le profil actif (host-side), **ne pas**
laisser le firmware agir (host mode, ou binding `80 00 FF FF`/`FF FF FF FF` dans le
profil actif — « disabled » = `80 00 FF FF`, pas `00 …` qui est un pointeur de macro
pourri, mtaelp §8.1.6) et injecter l'action via `uinput` ; sinon, laisser passer
(native). G-Shift logiciel : tracker l'état du slot « shift » dans le masque (mtaelp
§7.3 option A).

---

## 3. PRO X Wireless — casque `046d:0ABA`, HID++ 4.2

### 3.1 Ce que G HUB expose (référence)

Surface G HUB du PRO X (revues PCMag 2019 + guides produit) : EQ à 5 bandes avec
presets (80/240/750/2200/6600 Hz) et profils custom ; sidetone (niveaux 0-100, « the
best feature of the #1 » — seul réglage de sidetone est dans G HUB, pas de bouton
physique) ; **micro** : gain + chaîne Blue VO!CE (reduction de bruit, expander/gate,
de-esser, compresseur, limiteur, EQ voix 3 canaux, high-pass, presets pros) ; DTS
Headphone:X (sonorisation via la carte son USB) ; volume + mute **physiques** (molette
de volume + télécommande mute sur le câble / earcup) ; batterie (Lightspeed C541) ;
màj firmware. Sources : PCMag (me/au, 2019), guides drivertalent/otherworldlyhuman,
fact produit Logitech (USB sound card + DTS HX 2.0).

### 3.2 Faisabilité par fonction — **et le plafond PRO X**

Dump machine : **7 features** (ROOT, FEATURE SET, DEVICE FW VERSION `U1 12.01.B0203`,
DEVICE NAME, `EQUALIZER {8310}` V1, `SIDETONE {8300}` V0, `ADC MEASUREMENT {1F20}` V4 —
`solaar-show-2026-11-30.txt` L115-144). Unit ID `FFFFFFFF` (anonyme). Deux interfaces
HID HID++ 2.0 (dump archive `Solaar/docs/devices/Logitech PRO X Wireless Gaming
Headset 0ABA.txt` : hidraw2 avec 1F20, hidraw5 sans).

| Fonction G HUB | OK | Feature / fn | Détail & source |
|---|---|---|---|
| EQ (gains par bande) | ✅ R/W | `EQUALIZER {8310}` V1 — fn 0x00 (info : `count,dbRange,caps,dbMin,dbMax`), fn 0x10 (fréquences, pages de 7, u16 BE), fn 0x20 (gains i8, prefix `00`), fn 0x30 (gains, prefix `02`) | Solaar `settings_templates.py:Equalizer` L1590-1616 (implémentation V1, exercée sur G933/G733 du même socle : dumps `G933 … 0A5B.txt` L31-33, `G733 … 0AB5.text` L32-34). Machine : 10 bandes lues `{0..9: 0}` (dump L135-136). ⚠️ G HUB présente 5 bandes (80-6600 Hz, PCMag/drivertalent) alors que le feature en expose 10 sur 0ABA — le subset 5 bandes est une présentation UI ; les fréquences réelles se lisent par fn 0x10. ⚠️ **divergence OpenLogi** : `feature/equalizer.rs` implémente la feature **V2** avec d'autres fn (0..5 : info, fréquences, gains + `GainLocation` EEPROM/RAM + `GainPersistence`, plus fn 4/5 = **reduction de bruit micro**) — `#[creatable(id = 0x8310, version = 2)]`. Le dump machine dit **V1** → pour 0ABA, l'implémentation Solaar (fn 0x00/0x10/0x20/0x30) est la bonne ; les fn 4/5 (mic noise reduction) n'existent probablement pas sur notre fw — ⚠️ à sonder à la runtime (get fn 4 = INVALID_FUNCTION 0x07 ⇒ absente) |
| Sidetone (0..100) | ✅ R/W | `SIDETONE {8300}` V0 — fn 0x20 read / 0x30 write (FeatureRW par défaut) | `settings_templates.py:Sidetone` L1580-1586 (Range 0-100) ; OpenLogi `feature/sidetone.rs` (« Version 0 already carries the level functions: the G535 (046d:0ac4) and the G733 (046d:0b1f) report the feature at version 0 and answer them » — même socle) ; machine : 0 (dump L137-139) |
| Batterie | ✅ (fonctionnelle sur la machine) | `ADC MEASUREMENT {1F20}` V4 addr 0x00 (push) + read | **Corrige R1-A §2.1** : le dump archive affichait « Battery status unavailable. » mais le dump machine du 2026-11-30 montre « **Battery: 86% 4032mV, BatteryStatus.DISCHARGING** » (L141) — le feature est fonctionnel sur notre 0ABA. Décodage `hidpp20.py:decipher_adc_measurement` L2271 ; pattern établi sur G733/G535/G933 (R1-A §2.1). À re-sonder au boot (le feature signale aussi l'inactivité device, `notifications.py` `ADC MEASUREMENT` : `result` vide ⇒ `present = False`) |
| Power management (extinction auto, min 0-255) | ✅ R/W | `1F20` fn 0x10 read / 0x20 write (V2+) | `settings_templates.py:ADCPower` L1619-1629 (« Power off in minutes (0 for never) », `min_version = 2`) ; machine : 30 (dump L142-143) |
| Volume | ❌ (HID++) → audio stack | **aucun** `HEADSET_VOLUME {0200}`/`MIXER_AUDIO {0800}` dans le dump | Le volume est **physique** (molette) et passé par la carte son USB → sur Linux, gestion ALSA/PipeWire, hors scope HID++ du projet. Les ids existent dans le catalogue Solaar mais sont portés par la génération **Centurion** (dump `Solaar/docs/devices/PRO X 2 LIGHTSPEED 0AF7.text` : `HEADSET_*` 0x06xx, `CENTURION_*` 0x01xx — R1-A §2.2) |
| Mix musique/voix | ❌ (HID++) → audio stack | pas de `HEADSET_MIX {0609}` (ids `hidpp20_constants.py` L193-234, R1-A §2.2) | Sur Linux, les deux flux (game/chat) du casque arrivent comme canaux distincts de la carte son USB → le mix se fait dans le mixeur audio (PulseAudio/PipeWire), pas en HID++ |
| Mute micro | ❌ (HID++) → bouton physique + audio stack | pas de `HEADSET_MIC_MUTE {0601}` dans le dump | Le mute est un **bouton physique** (earcup/câble) exposé via l'interface audio USB (conso-mute), pas une feature HID++ 0ABA ; R1-A §2.2 |
| Chaîne micro Blue VO!CE (gain, débruitage, gate, de-esser, compresseur, limiteur, EQ voix 3 canaux, high-pass) | ❌ | **aucune feature** : pas de `LOGIVOICE {0900}`, pas de `MIXER_AUDIO {0800}`, pas de `0x06xx` dans le dump 0ABA | C'est **le** point du plafond. Où tourne la chaîne ? ⚠️ hypothèse la plus cohérente : **dans le dongle C541 (carte son USB)**, pas dans le casque — le PRO X « wireless » n'est qu'un émetteur audio ; G HUB pilote la chaîne via le driver audio USB (Windows), sans feature HID++ sur le casque. **GAP** : aucune capture G HUB / spec publique de la chaîne 0ABA ; la piste `ENABLE_HIDDEN_FEATURES {0x1E00}` est **écartée par le dump** : le 0ABA **n'a pas** de feature 0x1E00 (alors que G915 L258 et G502 X L107 du dump machine l'ont tous les deux) — il n'y a donc pas de mécanisme de déverrouillage de features cachées sur le casque. (GAP n°1 ci-dessous) |
| DTS Headphone:X | ❌ | rien en HID++ ; DSP propriétaire + licence Windows (R1-A §2.2 par élimination) | hors périmètre Linux de toute façon |
| Profils casque / per-app | ❌ | pas de `ONBOARD PROFILES {8100}`, rien | pas de persistance device ; le « profil » G HUB du casque = host-side (valeur EQ/sidetone poussée), donc HIDra peut faire un « profil par app » trivial = pousser EQ+sidetone au focus |
| Micro : niveau/monitoring | ⚠️ | le monitoring = sidetone (✅) ; le gain micro = carte son USB (ALSA) | le gain se règle dans le mixeur audio Linux, pas en HID++ |

**Le plafond PRO X, formulé.** Surface HID++ exploitable sur 046d:0ABA =
**EQ (8310) + sidetone (8300) + batterie (1F20) + power management (1F20)** — c'est
tout. Pas de volume, pas de mute, pas de mix, pas de chaîne micro, pas de DTS, pas de
profil, pas de feature cachée (0x1E00 absent du FEATURE SET). Raison : le firmware du
PRO X « 1 » n'implémente pas les features audio de la génération suivante
(Centurion, PRO X 2 / G522 : dump 0AF7 montre `0x0100-0x010A` + `0x0602/0x0604/0x0636`),
et le traitement audio avancé (Blue VO!CE) n'est pas porté par le casque mais par la
**carte son USB du dongle** — une interface sans API publique documentée (⚠️ hypothèse,
GAP n°1). Ce qui est faisable en v1 côté casque est donc intentionnellement très étroit
— ce n'est pas un manque de recherche, c'est le hardware (cf. R1-A §2.3 « Conclusion
PRO X », confirmé ici par le dump machine).

### 3.3 Dongle C541

Le C541 est présent sur la machine (hidraw23, « 1 paired out of 2 », « Device not
found » = casque branché en USB direct, §0). Réception = HID++ 1.0
Unifying-compatible (R1-A §2.3 : `base_usb.py:LIGHTSPEED_RECEIVER_C541` L175 ; OpenLogi
`receiver.rs` « verified with a G915 » ⚠️ la vérif OpenLogi est faite avec un clavier,
pas un casque ; C541 OpenLogi issue #512 « #1679 open, Windows-tested » ⚠️ non mergé).
Le casque est adressé en slot 1 ; les features 8310/8300/1F20 sont **sur le casque**
(0ABA), pas sur le dongle. En v1 : le casque câblé (hidraw20, index 0xFF) est le chemin
simple ; le dongle = stretch (mêmes features, route Unifying).

---

## 4. Priorisation v1 PROPOSÉE (à valider au grilling G1)

Argument d'ancrage : périmètre d'initiation (remap, macros simples, profils par app,
params device, profils embarqués si R/W) × faisabilité établie ci-dessus × valeur
utilisateur × risque d'écriture flash. Règle d'or issue de la faisabilité : **toute la
valeur « remap/macro/profil par app » est host-side** (evdev/uinput + focus), et les
écritures device (8100) ne sont jamais plus risquées qu'un « download de profil G HUB »
— donc stretch, pas indispensable.

### G915

| Rang | Fonction | Justification |
|---|---|---|
| **v1 indispensable** | Lecture batterie (1001) + notification | zéro risque, visible, 1 feature |
| **v1 indispensable** | Luminosité R/W (8040), polling R/W (8060) | « paramètres device », 2 fonctions triviales déjà exercées par Solaar |
| **v1 indispensable** | Remap G1-G5 par app (divert 8010 fn 0x20 → notif 1B04 → uinput) | **cœur du produit clavier** ; seul remap possible via HID++ (pas de 1B05) ; mécanisme établi Solaar + OpenLogi ; re-push au re-connect (contrainte connue) |
| **v1 indispensable** | Macros simples host-side sur G-keys (uinput, délais) | périmètre explicite ; aucun risk flash |
| **v1 indispensable** | Game Mode (4522) | 1 bit, valeur gaming directe |
| **v1 stretch** | Profils on-board : lecture + **sélecteur** (8100 fn 0x30/0x40) + mode on-board/host (fn 0x10/0x20) | lecture sans risque ; le switch de mode débloque le remap « propre » mais ⚠️ quirk TKL host mode à valider sur C33E |
| **v1 stretch** | Profils on-board : **écriture** (fn 0x60/0x70/0x80 + CRC) = « download de profil » G-HUB-like | établie en production (piper), mais écrire la flash d'un clavier au quotidien = dernier dans la file ; valider matériellement avant (GAP n°4) |
| **v1 stretch** | Profils par application (N profils host switch au focus) | abstrait host-side propre ; n'a besoin que des briques indispensables ci-dessus (les 4 premières lignes) — donc réalisable dès la base, mais la **valeur** dépend de la stabilité du divert G-keys |
| **v1 stretch** | Hosts : liste + renommage (1815) ; le switch reste au bouton physique | lecture/écriture triviale, faible valeur (déjà hardware) |
| **hors v1** | RGB/per-key (8071/8081) | décision d'initiation : Signal RGB |
| **hors v1** | Statistiques WPM/frappes | GAP analyticsKeyEvents (R1-A §1.1) |
| **hors v1** | Remap HID++ des touches standards | impossible (pas de 1B05) — le remap standard est host-side, **dans** le périmètre mais sans valeur distincte « v1 » au-delà du framework commun clavier/souris |

### G502 X Plus

| Rang | Fonction | Justification |
|---|---|---|
| **v1 indispensable** | DPI R/W (2201) + presets (table 8100, fn 0x0B/0x0C en on-board) | cœur souris ; attention « temporary en on-board » (mtaelp §6.1) → la valeur durable passe par l'écriture du profil (stretch) |
| **v1 indispensable** | Polling R/W (8060), batterie (1004) | paramètres device triviaux |
| **v1 indispensable** | Remap boutons standards par app (evdev + uinput) | L/R/M/Back/Forward = events input normaux ; aucun HID++ requis |
| **v1 indispensable** | **Capture boutons firmware-only via 8110** (start/stop + diff masque) | **prérequis du remap G6-G9/tilt** ; mécanisme établi (§2.3) ; ⚠️ cartographie des slots à faire **sur notre 4099** (aucun layout existant, GAP n°2) |
| **v1 indispensable** | Macros simples host-side (boutons capture → uinput) | périmètre explicite |
| **v1 stretch** | Host mode 8100 (fn 0x10 = 2) + mapping spy fn 0x03/0x04 | le « vrai » remap des boutons firmware (le tap on-board laisse le firmware agir) ; la persistance au rebranchement (re-push mapping + mode) est le coût — à mesurer |
| **v1 stretch** | HiRes wheel (2121 : résolution/inversion) | 2 bits, valeur réelle pour le scroll fin |
| **v1 stretch** | Profils on-board lecture + **écriture** (8100, format lu à la runtime — ⚠️ 3 vs 5, GAP n°5) = download de profils G-HUB-like, y compris bindings boutons + macros device (format 1, mtaelp §3.8) | la fonctionnalité la plus puissante (persistance sans host), la plus lourde à faire **sûrement** (read-modify-write, CRC, quirk libratbag — mtaelp §8.1) ; dernier dans la file après que la capture 8110 + host-side soit stable |
| **v1 stretch** | Profils par application (host, au focus) | mêmes briques que G915 + la brique 8110 |
| **hors v1** | RGB (8071/8081) | Signal RGB |
| **hors v1** | Free-spin / SmartShift | feature absente du hardware |

### PRO X

| Rang | Fonction | Justification |
|---|---|---|
| **v1 indispensable** | EQ R/W (8310, 10 bandes lues fn 0x10, gains fn 0x20/0x30) | **presque toute la valeur G HUB** du casque ; implé Solaar V1 directe (notre fw = V1) ; ⚠️ présenter les 5 bandes G HUB ou les 10 réelles (décision UI, non bloquante) |
| **v1 indispensable** | Sidetone R/W (8300, 0-100) | idem ; la fonction « best of the #1 » (revues) |
| **v1 stretch** | Affichage batterie (1F20) + power management (fn 0x10/0x20) | fonctionnel sur la machine (86 % 4032 mV) ; trivial |
| **v1 stretch** | « Profils par app » casque = pousser EQ+sidetone au focus (host-side uniquement) | trivial une fois EQ/sidetone en place ; valeur limitée (2 réglages) |
| **hors v1 (plafond hardware)** | Volume, mix, mute, chaîne micro Blue VO!CE, DTS | **pas de feature HID++** (§3.2) ; volume/mute/mix passants par l'audio stack Linux (ALSA/PipeWire) — documenter comme « géré par le système », pas par HIDra |

### Transversal (les 3 devices)

- **v1 indispensable** : détection (root ping + feature set, §R1-A 0.1), swid propre,
  udev rule rootless (R1-A §0.2), **re-push de l'état à chaque (re)connect** (divert
  8010, mode 8100, mapping 8110 — les trois reviennent « propres » au rebranchement).
- **v1 stretch** : dongles C547/C53A/C541 comme route d'accès (au-delà du « détection »)
  ; les devices câblés (G915 C33E, PRO X 0ABA) suffisent pour le MVP.
- **hors v1** : écriture DFU (00D0/00C2 « never touch », mtaarp §8.2), features
  internes/hidden 0x18xx/0x1Exx, Centurion.

---

## 5. Gaps et incertains consolidés (numérotés pour le grilling)

1. **GAP — chaîne micro du PRO X (Blue VO!CE)** : où elle s'exécute (hypothèse : dongle
   C541 = carte son USB, pas le casque) et comment G HUB la pilote. Aucune source
   primaire publique. Probes possibles : `lsusb -v` sur 0ABA/C541 (fonctions USB
   audio + interfaces), capture USB (usbmon) avec G HUB actif sur Windows — hors
   portée Linux de ce ticket. La piste 0x1E00 est **écartée** par le dump (feature
   absente du FEATURE SET du 0ABA).
2. **GAP — cartographie 0x8110 de la G502 X Plus (4099)** : count + mapping fn 0x03 +
   attribution physique des slots. Aucun layout dumpé nulle part (OpenLogi
   `for_model_key("04099")` = `None`, test L346 de `binding/gaming.rs`). À faire sur la
   machine (lecture seule d'abord), en s'appuyant sur le layout c08b de mtaelp §3.7.
3. ⚠️ **start-spy obligatoire ?** divergent (libratbag #1831 : automatique sur c08b ;
   MX518 : non) — règle de prudence retenue : fn 0x01 au boot, fn 0x02 à la sortie
   (comportement OpenLogi).
4. ⚠️ **écriture 8100 G915** : format 4 + CRC établis (libratbag/piper en production),
   mais **jamais testé sur notre C33E** — cycle écriture→lecture à valider avant
   activation (aucune spec publique Logitech 0x8100, mtaelp §9.10).
5. ⚠️ **format de profil G502 X Plus** : mtaelp §3.2 dit **5** (X PLUS), R1-A §3 évoquait
   **3** (X « via dongle »), le câblé c099 = **4** (dump omalogi cité mtaelp §3.2).
   Trancher à la runtime : byte 1 de la réponse fn 0x00 de 8100.
6. ⚠️ **EQ 0x8310 en versions** : dump machine = **V1** (fn 0x00/0x10/0x20/0x30,
   Solaar), OpenLogi implémente **V2** (fn 0..5 + mic noise reduction) — utiliser V1
   pour le 0ABA ; sonder fn 4/5 pour connaître le vrai plafond micro (GAP n°1 adjacent).
7. ⚠️ **mode host G915** : quirk « borks the function keys » documenté sur le TKL
   (Solaar CHANGELOG 1.0.4, `settings_templates.py` L613-614) — à valider sur le
   full-size C33E avant d'activer le remap « propre » (mode host) sur clavier.
8. ⚠️ **0x8110 setMouseButtonMapping (fn 0x04)** : byte layout « unverified on hardware »
   (mtaelp §9.4) — n'utiliser fn 0x04 que si le host mode est retenu, et valider par
   re-lecture fn 0x03.
9. ⚠️ **persistance du mode host au rebranchement** : non tranché par aucune source
   (mtaelp §9.5) — concevoir le re-push systématique comme s'il ne persistait pas
   (c'est le cas du divert 8010, établi).
10. ⚠️ **batterie G915 1001** : le % est une **estimation** par table mV→%
    (`estimate_battery_level_percentage`, Solaar) — pas un pourcentage firmware.
11. ✅ **correction R1-A §2.1** : l'ADC 1F20 du 0ABA **est fonctionnel** sur la machine
    (86 % 4032 mV, dump 2026-11-30) — le « Battery status unavailable. » venait du dump
    archive (casque inactif au moment de la capture ; note `get_adc_measurement`
    L1911-1917 : « produces an error for headsets that are connected but inactive »).
