# R1-A — Protocole « UBS/LFK » : couverture par device en HID brut

Ticket de recherche #3 (R1) — volet A. Date : 2026-11-30.
Périmètre : ce qui est **réellement faisable en HID brut** via le protocole Logitech,
device par device, chaque affirmation remontée à sa source primaire.

**Méthode et sources.** Tout a été relis dans le code local cloné dans ce repo
(`Solaar/`, `OpenLogi/`), complété par les sources citées en ligne :
la draft spec Logitech HID++ 2.0 (lekensteyn.nl), `Logitech/cpg-docs`, le pilote noyau
Linux `hid-logitech-hidpp.c` / `hid-logitech-dj.c`, libratbag/piper (issues), les dumps
de devices réels conservés dans `Solaar/docs/devices/`, et les docs OpenLogi
(openlogi.org/hidpp). Convention de citation : `chemin/fichier:fonction` pour le code
local, URL pour le web. `⚠️ incertain` = divergent ou non vérifié sur les nôtres ;
`GAP` = indécidable faute de source primaire.

## 0. Le protocole : ce que « UBS/LFK » recouvre en réalité

**Constat important — ⚠️ incertain (terminologie).** Aucun des corpus consultés
(Solaar, OpenLogi, noyau Linux, libratbag, cpg-docs, specs publiques, GitHub) ne contient
les termes « UBS » ni « LFK » comme nom de protocole. Ils n'apparaissent ni dans
`Solaar/lib/**`, ni dans `OpenLogi/crates/**`, ni dans `OpenLogi/docs/**`. L'acronyme du
ticket ne correspond à aucune spec publique. Ce que les sources appellent explicitement,
et ce que HIDra doit implémenter, est :

1. **HID++ 1.0 / 2.0** — le protocole vendor Logitech qui porte tout le reste.
   Noyau Linux : « the first version hidpp10 is known as register access protocol or
   RAP, the second version hidpp20 is known as feature access protocol or FAP »
   (`drivers/hid/hid-logitech-hidpp.c`, torvalds/linux,
   https://github.com/torvalds/linux/blob/master/drivers/hid/hid-logitech-hidpp.c).
   Draft spec officielle :
   https://lekensteyn.nl/files/logitech/logitech_hidpp_2.0_specification_draft_2012-06-04.pdf
   + le dossier Drive public Logitech référencé par `Logitech/cpg-docs`
   (https://github.com/Logitech/cpg-docs) et par `OpenLogi/crates/openlogi-hidpp/src/lib.rs`
   (doc du crate : « Logitech kindly provided a public Google Drive folder with a lot of
   documentation on HID++ and several device features »).
   La couche HID++ 1.0 (registre, pairing, enums de récepteurs) :
   https://lekensteyn.nl/files/logitech/logitech_hidpp10_specification_for_Unifying_Receivers.pdf
2. **Le transport « eQUAD Lightspeed »** pour les dongles G : les dongles Lightspeed
   répondent aux **mêmes registres HID++ 1.0 que Unifying** ; seuls le nom et le type de
   lien diffèrent. OpenLogi : « The Lightspeed dongles bundled with G-series devices
   answer the same HID++ 1.0 registers as Unifying »
   (https://openlogi.org/hidpp/receivers ; code : `OpenLogi/crates/openlogi-device-registry/src/receiver.rs`
   — `RECEIVERS[]` liste `0xc539/0xc53a/0xc53d/0xc53f/0xc541/0xc547/0xc54d` tous en
   `ReceiverProtocol::Unifying`). Le noyau confirme les variantes radio côté dongle :
   types `0x0c..0x11` = « eQUAD Lightspeed 1 / 1.1 / 1.2 »
   (`drivers/hid/hid-logitech-dj.c`,
   https://android.googlesource.com/kernel/common/+/refs/heads/android11-5.4/drivers/hid/hid-logitech-dj.c).
   OpenLogi documente aussi le bitfield `DeviceTransport` (usb / e_quad / btle / bluetooth)
   du feature 0x0003 (https://openlogi.org/hidpp).
3. **Centurion** — le transport dongle/casque de la génération PRO X 2 / G522, avec ses
   report IDs 0x50/0x51 et ses features 0x01xx/0x02xx/0x06xx (pas HID++ 2.0 classique).
   Voir § PRO X.

**Implique direct pour HIDra :** il n'y a pas de « quatrième protocole » à implémenter.
G915 et G502 X = HID++ 2.0 sur hidraw (device direct ou via dongle Lightspeed).
PRO X (0ABA) = HID++ 2.0 minimal sur hidraw direct. PRO X **2** / G522 = Centurion.

### 0.1 Cadres (framing) à implémenter

- Report **0x10** court (7 octets, 3 params) et **0x11** long (20 octets, 16 params) ;
  layout `[ReportID, DeviceIndex, FeatureIndex, Function<<4|SwId, params…]`, grand
  endianness par défaut. Sources : draft spec 2.0 (lien §0),
  `Solaar/lib/logitech_receiver/base.py` (`HIDPP_SHORT_MESSAGE_ID = 0x10`,
  `HIDPP_LONG_MESSAGE_ID = 0x11`, `SHORT_MESSAGE_SIZE = 7`, `_LONG_MESSAGE_SIZE = 20`),
  libratbag `hidpp20.h` (cité dans
  https://github.com/mtaelp/g502-hub-windows/blob/main/docs/protocol.md §1.1).
  Il existe aussi un report « very long » 0x12 (64 B) sur certains devices
  (base.py `DJ_MESSAGE_ID = 0x20` gère un autre cas ; noté dans la même doc mtaelp §1.1).
- **Device index** : dongle = 0xFF ; devices appariés = n° de slot (1..6) ; device
  direct (câble) = 0xFF. Solaar `base.py` (`Receiver.number = 0xFF` dans
  `centurion.py:250`, commentaire `receiver.rs` OpenLogi : « always addressed at device
  index 0xFF ») ; noyau : `hid-logitech-hidpp.c` « sets the index to ff in every request
  it sends » (cité dans
  https://github.com/hex-dump/perihub/blob/main/docs/protocols/logitech-usb-hidpp.md).
- **Software ID (swid)** : nibble bas du byte fonction. 0 = événements non sollicités.
  Usagers connus : noyau 0x01, Solaar 0x0B, libratbag 0x08, G HUB 0x0D, firmware 0x0F
  (`Solaar/lib/logitech_receiver/base.py` L~897-915 ;
  https://github.com/mtaelp/g502-hub-windows/blob/main/docs/protocol.md §1). HIDra doit
  choisir un swid libre et le faire respecter (le draft spec le définit).
- **Collections HID** : les devices anciens/récepteurs exposent HID++ sur la vendor page
  **0xFF00** (usage 1 = court, usage 2 = long) ; les devices plus récents utilisent
  **0xFF43** ; les collections d'usage ne sont pas fiables pour identifier le port, il
  faut sonder (root ping) collection par collection. Source :
  https://github.com/hex-dump/perihub/blob/main/docs/protocols/logitech-usb-hidpp.md
  (table PRO K/DA 046d:c339 : interface 1 porte `ff43/0602`, `ff43/0604`).
  À re-vérifier matériellement sur nos 3 devices (voir gap n°7, §4.1).
- **Découverte** : ROOT (0x0000) fn1 `getProtocolVersion`/ping (réponse 0x8F = HID++ 1.0),
  fn0 `getFeature(featId) → index` ; FEATURE_SET (0x0001) énumère.
  `Solaar/lib/logitech_receiver/hidpp20.py:FeaturesArray` (L140+),
  `OpenLogi/crates/openlogi-hidpp/src/feature/root.rs`, `feature_set.rs`.

### 0.2 Rootless Linux : accès hidraw sans root

- Solaar fournit un udev rule qui donne `uaccess` (ACL) + optionnellement
  `plugdev` sur tous les hidraw `idVendor==046d` :
  `Solaar/rules.d/42-logitech-unify-permissions.rules`. C'est le mécanisme de référence
  rootless : ACL udev, pas de root au runtime.
- Conflit noyau à savoir : le driver `hid-logitech-dj` **claime** certains dongles
  (C541/C545 y sont ; C547 non) et crée des pseudo-devices input ; `hid-logitech-hidpp`
  prend certains devices (pas C33E/C099 → `hid-generic`). Tant que le noyau claim le
  dongle, il ne le voit pas en hidraw libre — solution : module param
  `hid_logitech_dj`/unbinding du driver noyau sur l'interface concernée, comme le font
  Solaar et les outils. Preuves : `Solaar/docs/devices/Lightspeed Receiver C541.txt`
  (dongle C541 vu par Solaar seul) ; discussion libratbag#1178 (C541/C545 non listés
  dans `hid_logitech_dj`, C545 vu via `logitech-djreceiver` d'après les logs udev) ;
  `Solaar/docs/devices/G915 … C33E.text` (device câblé vu sur `/dev/hidraw13`) ;
  le gist ci-dessous décrit la séparation des transports câble/dongle.
- Le clavier câblé C33E expose au moins 3 interfaces HID (clavier standard, consumer,
  vendor HID++/HID++2.0) — l'interface HID++ est la 3e (0-based 2) ; cf. gist
  https://gist.github.com/myaiexp/ce62498e0d702f2a3b289be58218822c (« the keyboard's
  third USB interface, which speaks HID++ », table des transports C33E↔C547) et le dump
  Solaar qui utilise `/dev/hidraw13` (L6 du dump C33E). **À confirmer par `lsusb -v`**
  sur notre machine (GAP 4.2).

## 1. G915 — clavier, `046d:c33e` (câblé), wpid `407C`, dongle `046d:c547`

Identité établie par dump Solaar réel du PID exact :
`Solaar/docs/devices/G915 WIRELESS RGB MECHANICAL GAMING KEYBOARD C33E.text` —
HID++ **4.2**, polling 1 ms (1000 Hz), Model ID `B354407CC33E`, 37 features,
bootloader BOT 77.03.B0041 + firmware MPK 09.04.B0042. (Le TKL `C343`/wpid `408E` a la
même liste de features — dump `G915 TKL … 408E.txt`.)

⚠️ incertain : le PID « c33e » du ticket est bien le G915 **full-size câblé** (dump
C33E), mais la version embarquée ici date d'avant le TKL ; le TKL est `C343`. Nos
affirmations de features valent pour les deux (mêmes 37 features, mêmes versions dans
les deux dumps) ; seul le mapping RGB per-key diffère selon la matrice de touches
(`g915x-rgb` : https://github.com/joshman1019/g915x-rgb, pour le X `C359`).

### 1.1 Lectures

| Donnée | Feature / fn | Source |
|---|---|---|
| Batterie (mV + état charge, % estimé) | `BATTERY VOLTAGE {1001}` V3 — dump C33E L35-36 : « Battery: 70% 3965mV, recharging » ; décodage `Solaar/lib/logitech_receiver/hidpp20.py:decipher_battery_voltage` (L2207) + courbe mV→% `estimate_battery_level_percentage` (L2280) ; ⚠️ le % affiché par Solaar est une **estimation** d'une table mV→% | idem. Note : les G-series n'implémentent que 0x1001 (pas 0x1000/0x1004) — https://github.com/KaBanei/peripheral-battery/blob/main/docs/protocols.md §1 |
| Firmware (versions, unité) | `DEVICE FW VERSION {0003}` V4 — dump C33E L23-29 ; implémentation `hidpp20.py:get_firmware` (L1771) | idem |
| Nom / type | `DEVICE NAME {0005}` — dump L30-32 ; `hidpp20.py:get_name`/`get_kind` (L1836-1870) | idem |
| Taux de scrutation courant | `REPORT RATE {8060}` fn 0x10 — dump L65-68 (« Polling Rate (ms): 1 ») ; `hidpp20.py:get_polling_rate` (L2125) | idem |
| États host (hôtes appariés, host courant) | `CHANGE HOST {1814}` V1 + `HOSTS INFO {1815}` V1 — dump L37-41 ; `hidpp20.py:get_host_info`/`get_host_name`/`set_host_name` (L2095+) | idem |
| Modes on-board / profils (secteurs, résolutions, contenu) | `ONBOARD PROFILES {8100}` V0 — dump L61-64 ; lecture `hidpp20.py:OnboardProfiles.from_device` (L1662, fn 0x00 info + 0x50 memory read) ; format profil G915 = **4** (libratbag, cité dans https://github.com/mtaelp/g502-hub-windows/blob/main/docs/protocol.md §0.2 « 4 \| G915, G502 X wired c099 ») et notes https://github.com/mevdschee/logirgb/blob/main/research/8100-onboard-profiles.md (« G915 / G815 keyboards … libratbag treats it like format 2 ») | idem |
| Liste des touches reprogrammables | `REPROG CONTROLS V4 {1B04}` — dump L84-90 : **2 touches seulement** exposées : « Host Switch Channel 1 / 2 », divertable ; implémentation `hidpp20.py:KeysArrayV4` (L761) + `get_keys` (L1939) | idem |
| LED G/M/MR (état) | `GKEY {8010}`, `MKEYS {8020}`, `MR {8030}` — dump L51-59 | idem |
| Luminosité | `BRIGHTNESS CONTROL {8040}` — dump L60 | idem |
| État statutaire wireless (power on/off) | `WIRELESS DEVICE STATUS {1D4B}` — dump L33 ; notifications.py L321-335 | idem |

⚠️ incertain — **statistiques (frappes, WPM, distance)** : le G915 n'expose **aucun**
feature `XY_STATS`/`WHEEL_STATS`/compteur dans le dump. Seul indice : un event
`analyticsKeyEvents` existe côté `REPROG_CONTROLS_V4` (address 0x20) mais Solaar ne le
décrypte que comme log (`notifications.py` L373-375 « received analyticsKeyEvents »).
→ **GAP** : pas de lecture fiable des stats de clavier par HID++ ; ce que G HUB affiche
comme « frappes / distance » vient de l'analyse host-side de l'événement analytics,
format non documenté publiquement.

### 1.2 Écritures

| Action | Feature / fn | Source |
|---|---|---|
| Taux de scrutation (1/2/4/8 ms) | `REPORT RATE {8060}` write — OpenLogi `report_rate.rs` (bits 1..8 ms) ; Solaar dump « Taux de scrutation (ms) (saved): 1 » = le set est exercé par Solaar | idem |
| LED RGB (effets, couleurs, zones) | `RGB EFFECTS {8071}` V0 + `PER KEY LIGHTING V2 {8081}` V2 — dumps L42-43 ; Solaar `settings_templates.py:PerKeyLighting` (L3845) ; projet dédié G915 X : https://github.com/joshman1019/g915x-rgb (set/commit per-key via 0x8081) ; doc Perihub sur l'éclairage clavier HID++ (https://github.com/hex-dump/perihub/blob/main/docs/protocols/logitech-keyboard-lighting.md) | idem |
| Luminosité | `BRIGHTNESS CONTROL {8040}` write | dump L60 |
| Déroutement G-keys/M-keys (mode « software », la G-key émet un report HID++ au lieu du macro on-board) | `GKEY {8010}` fn 0x20 write — Solaar `settings_templates.py:DivertGkeys` (L673-686, `write_fnid=0x20`, valeurs 0x01/0x00) ; confirmé indépendamment par le gist « GKEYS.setSoftwareControl(1) » (lien §0.2) : le clavier revient **seul** en mode on-board après chaque ré-enumeration USB → HIDra doit re-pousser le mode | idem |
| LED M1-M3 / MR | `MKEYS {8020}`, `MR {8030}` writes | dump L54-59 |
| Mode on-board ↔ host (qui détient le contrôle des boutons/profils) | `ONBOARD PROFILES {8100}` fn 0x10 (set mode) / 0x20 (get) — `hidpp20.py:set_onboard_mode`/`get_onboard_mode` (L2114-2123), `OnboardMode` (MODE_ONBOARD=1, MODE_HOST=2) | ⚠️ incertain : quirk Solaar — « Add quirk for G915 TKL keyboard because its host mode interferes with its Fn keys » (`Solaar/CHANGELOG.md` 1.0.4 ; code : `settings_templates.py` L613-614 commenté : « host mode borks the function keys on the G915 TKL »). Le mode host est donc **utilisable mais fautif sur le TKL** ; à tester sur le full-size |
| Profils on-board — **LISIBLÉS** | `ONBOARD PROFILES {8100}` fn 0x00 (info) + fn 0x50 (memory read) — Solaar `hidpp20.py:OnboardProfiles.from_device` (L1662), `get_profile_headers` (L1639), `read_sector` (L1699) ; libratbag `src/hidpp20.c` `hidpp20_onboard_profiles_get_profiles_desc` (L1861) + `CMD_ONBOARD_PROFILES_MEMORY_READ 0x50` (L1799) ; layout de profil = `union hidpp20_internal_profile` (`src/hidpp20.h` L1829-1856 : report_rate, dpi[5], bindings boutons[16], alt_bindings[16], nom, timeouts, CRC) | **Établi (code, deux implémentations concordantes)** |
| Profils on-board — **ÉCRIVABLES** | fn 0x60 (start: sector, offset 0, size) → fn 0x70 (chunks de 16 o) × N → fn 0x80 (end) ; CRC **CCITT** sur le secteur moins 2 octets écrit dans les 2 derniers octets | **Établi (code)** : libratbag `src/hidpp20.c` `hidpp20_onboard_profiles_write_sector` (L2015-2053 : `CMD_ONBOARD_PROFILES_MEMORY_ADDR_WRITE 0x60` L1800, `MEMORY_WRITE 0x70` L1801, `MEMORY_WRITE_END 0x80` L1802, `hidpp_crc_ccitt` L2031) ; Solaar `hidpp20.py:OnboardProfiles.write_sector` (L1718-1728, `common.crc16`) + `write` (L1730) ; le CRC doit matcher celui lu (check L1938-1943). **La question clé du ticket est tranchée : OUI, les profils on-board du G915 sont lisibles ET écrivables en HID++ brut** (piper/ratbag le fait en production) |
| **Macros G-keys** (contenu du secteur) | Binding bouton : `union hidpp20_button_binding` (4 o, `src/hidpp20.h` L626-666) — `HIDPP20_BUTTON_MACRO 0x00` → {page, 0, offset} ; `HID_TYPE_KEYBOARD 0x82` → {modifs, key} ; `SPECIAL 0x90` → {special, 0, profile} (0x03 next DPI, 0x08 next profile, 0x0b G-Shift…) ; `DISABLED 0xFF`. Macro = séquence de `union hidpp20_macro_data` (3 o, L854-876) : `DELAY 0x40` {time u16}, `KEY_PRESS 0x43` {modifier, key}, `KEY_RELEASE 0x44`, `BUTTON_DOWN/UP 0x41/0x42`, `JUMP 0x60` {offset, page}, `END 0xff` ; flags L830-832 (`WAIT_FOR_RELEASE 0x01`, `REPEAT_WHILE_PRESSED 0x02`…) | **Établi (code)** : libratbag `src/hidpp20.h` L616-617, L626-666, L830-846, L854-876 ; lecture/parse `src/hidpp20.c` `hidpp20_onboard_profiles_parse_macro` (L2443), `…_read_macro` (L2374), binding `case HIDPP20_BUTTON_MACRO` (L2602-2610) ; **écriture** `hidpp20_onboard_profiles_write_profile` (L2940) → `write_sector` (secteurs profils) puis `write_dict` (L2524, secteur 0) ; le format clavier G915 = `PROFILE_TYPE_G915 0x04` (L1817) accepté explicitement par `hidpp20_onboard_profiles_validate` (L2238-2242, avec G402 0x01, G303 0x02, G900 0x03, G502X 0x05). ⚠️ incertain : Logitech n'a **jamais publié** de spec 0x8100 (https://github.com/mtaelp/g502-hub-windows/blob/main/docs/protocol.md §10 : « No public Logitech spec exists for 0x8100 … Everything above is reverse-engineered ») — libratbag (MIT) est la source primaire de référence ; **valider matériellement** un cycle écriture→lecture sur notre C33E avant de l'activer dans HIDra |
| Désactivation de touches (game mode) | `KEYBOARD DISABLE BY USAGE {4522}` — dump L49 ; Solaar settings « disable keys by usage » | idem |
| Changer d'hôte / renommer host | `CHANGE HOST {1814}` + `HOSTS_INFO {1815}` fn 0x40 (write name) — `hidpp20.py` L2095-2112 | idem |
| DFU (màj firmware) | `DFU {00D0}` V3 + `DFUCONTROL SIGNED {00C2}` — dump L69-70 | idem |

Non exposé (absent du dump de features) : `FULL_KEY_CUSTOMIZATION` (0x1B05),
`REPROG CONTROLS` avec actions macro libres, `PROFILE_MANAGEMENT` (0x8101) → le remap
« arbitraire » de toutes les touches par HID++ **n'existe pas** sur ce firmware ;
ce que fait G HUB pour le mapping des G-keys est soit du mode host, soit du contenu des
secteurs 8100. ⚠️ incertain : quelle part exacte G HUB pousse via 8100 vs via le mode
host — pas de capture publique fournie.

**Usage réel confirmé** : piper/ratbag (libratbag) **écrit le secteur 0x8100 pour
programmer les macros G-keys du G915 en câblé** — les macros G-keys vivent donc bien
dans les secteurs de profil 0x8100, et l'écriture par HID++ brut est une fonction en
production : réponse acceptée dans
https://unix.stackexchange.com/questions/705559 (`ratbagctl … profile 0 button 0
action set macro KEY_1`), issue piper #714 (complété), et le device file
`logitech-g915.device` (`DeviceMatch=usb:046d:c33e`, `Driver=hidpp20`,
`DeviceIndex=1` — en câblé l'index 0xFF/255 est celui qu'utilise un host direct, cf.
commentaire TheGubson, libratbag#1661). Le wire-format exact est celui donné dans la
table ci-dessus (source : `src/hidpp20.c`/`src/hidpp20.h` de
https://github.com/libratbag/libratbag, branch master, lu le 2026-11-30).

### 1.3 Notifications / événements remontés par le device

| Événement | Feature (sub_id = index de feature) | Source |
|---|---|---|
| Niveau de batterie (poussé par le device) | `BATTERY VOLTAGE {1001}` addr 0x00 | `notifications.py` L267-271 |
| Statut wireless (allumé / demande de reconfiguration software) | `WIRELESS DEVICE STATUS {1D4B}` addr 0x00 | `notifications.py` L321-335 |
| Appui G-keys / M-keys (uniquement si déroutées) | `REPROG_CONTROLS_V4 {1B04}` addr 0x00 (4 CIDs) ; rawXY 0x10 ; analytics 0x20 | `notifications.py` L364-377 ; gist §0.2 (20-byte report 0x11) |
| Changement de luminosité | `BRIGHTNESS CONTROL {8040}` | `notifications.py` L417-429 |
| Activité/inaactivité RGB (mode éco) | `RGB EFFECTS {8071}` fn 1 onUserActivity | `notifications.py` L431-437 ; `rgb_power.py` |
| Commutation de profil on-board (secteur actif) | `ONBOARD PROFILES {8100}` addr 0x00 (secteur) / 0x10 (résolution) | `notifications.py` L397-414 |

Côté **dongle C547** (pas le device) : notifications HID++ 1.0 sub-id 0x41
(connect/disconnect eQUAD, device-info byte : type + flags logiciel/encrypt/offline,
wpid LE) — `notifications.py:_process_hidpp10_notification` (L176-236), OpenLogi
`unifying.rs` + doc https://openlogi.org/hidpp/receivers (« The 0x41 connection
notification »). « Notifications: wireless, software present (0x000900) » = flags du
registre 0x00 du dongle — dump `Solaar/docs/devices/Lightspeed Receiver C547.txt`.

### 1.4 G915 — synthèse HIDra

- Câble C33e : hidraw direct, index 0xFF, ping root (0x0000 fn1) → 4.2, discovery.
- Dongle C547 : route « Unifying-compatible » (HID++ 1.0 registers) ; device en slot 1.
  OpenLogi : C547 reconnu, « verified with a G915 (WPID 0x407c) and G502 X »
  (`receiver.rs` L105-110 ; issue AprilNEA/OpenLogi#512, https://github.com/AprilNEA/OpenLogi/issues/512).
  ⚠️ incertain : OpenLogi ne couvre que **partiellement** les features G (tracking
  « Gaming-device features … #886 ») ; son G915 y est surtout testé en fixtures
  (`openlogi-agent-core/src/orchestrator/tests/device_settings.rs` g915) — pour HIDra,
  Solaar reste la référence d'implémentation la plus complète.
- Pas de « feature clavier de statistiques » → les stats de G HUB ne sont pas
  reproductibles par simple lecture HID++ (GAP §1.1).

## 2. PRO X Wireless — casque, `046d:0aba` (câblé, USB), dongle `046d:c541`

Identité par dump Solaar réel du PID exact :
`Solaar/docs/devices/Logitech PRO X Wireless Gaming Headset 0ABA.txt` — HID++ **4.2**.
**Le casque expose DEUX interfaces HID, toutes deux parlant HID++ 2.0** (deux entrées
`046d:0ABA` dans le même dump, `/dev/hidraw2` et `/dev/hidraw5`) :
- interface 1 (`hidraw2`) : ROOT, FEATURE SET, DEVICE FW VERSION, DEVICE NAME,
  `EQUALIZER {8310}`, `SIDETONE {8300}`, `ADC MEASUREMENT {1F20}` (7 entrées, en-tête
  « Supports 6 » — ⚠️ incertain : off-by-one de l'affichage Solaar, probablement ROOT
  non compté) ; « Battery status unavailable. »
- interface 2 (`hidraw5`) : les 6 mêmes **sans** `ADC MEASUREMENT` (EQ + sidetone
  seulement, avec valeur « Sidetone (saved): 0 »).
Unit ID `FFFFFFFF` (anonyme — le firmware ne fournit pas de serial), fw U1 12.01.B0203,
`Kind: None` (le type n'est pas reporté par 0x0005 — HIDra devra connaître le kind par
le PID, cf. `Solaar/lib/logitech_receiver/descriptors.py` L462-469 : `PRO Headset`,
`interface=3`, `kind=headset`).

Le PRO X n'est **pas** un device Centurion (contrairement au PRO X 2, 0AF7). Il ne porte
aucune feature de la famille Centurion/headset-2.0 (`HEADSET_VOLUME 0x0200`,
`HEADSET_MIX 0x0609`, `HEADSET_MIC_MUTE 0x0601`, `CENTURION_BATTERY_SOC 0x0104`, etc. —
ids référencés dans `Solaar/lib/logitech_receiver/hidpp20_constants.py` L178-220,
aucun présent dans le dump 0ABA).

### 2.1 Exposé en HID (lisable / écrivable)

| Donnée | Feature / fn | L | É | Source |
|---|---|---|---|---|
| Firmware | `DEVICE FW VERSION {0003}` — dump L11-17 | ✓ | — | `hidpp20.py:get_firmware` |
| Nom / type | `DEVICE NAME {0005}` — dump L18-20 | ✓ | — | idem |
| EQ (gains par bande ; 10 bandes observées sur les G933/G733 du même socle — ⚠️ à confirmer sur le 0ABA) | `EQUALIZER {8310}` | ✓ | ✓ | `Solaar/lib/logitech_receiver/settings_templates.py:Equalizer` (L1590-1616 : read fn 0x00 info + 0x10 fréquences par page de 7, **write fn 0x30**) ; ⚠️ incertain : OpenLogi implémente la même feature avec des fn différentes (0..3 : `get_eq_info`/`get_frequency_gains`/`set_frequency_gains` + enums `GainLocation`/`GainPersistence`) — `OpenLogi/crates/openlogi-hidpp/src/feature/equalizer.rs`. Les deux implémentations coexistent dans la communauté sans reconciliation publique ; le dump 0ABA ne versionne pas la feature. Les casques G du même socle (G933/G733, `EQUALIZER V1`) sont exercés par Solaar avec les gains 0..11 (dumps `G933 … 0A5B.txt` L31-33, `G733 … 0AB5.text` L32-34) |
| Sidetone (0..100) | `SIDETONE {8300}` V0 — dump L47-49 (« Sidetone: 0 ») | ✓ | ✓ | `settings_templates.py:Sidetone` (L1580-1586) ; OpenLogi `feature/sidetone.rs` (« Version 0 already carries the level functions: the G535 (046d:0ac4) and the G733 (046d:0b1f) report the feature at version 0 and answer them ») — même socle que le PRO X |
| Batterie ? | `ADC MEASUREMENT {1F20}` présent **uniquement sur l'interface 1** du 0ABA (dump L23) ; « **Battery status unavailable.** » sur les deux interfaces (dump L24, L50) | ⚠️ | — | Décodage : `hidpp20.py:decipher_adc_measurement` (L2271) ; le feature est démontré fonctionnel sur des casques du même socle : G733 « Battery: 89% 4058mV » (`G733 … 0AB5.text` L38-39), G535 « 60% 3920mV » (`G535 … 0AC4.txt` L27-28), G933 « 100% 4183mV » (`G933 … 0A5B.txt` L37-38). ⚠️ incertain : sur le 0ABA proprement, jamais observé fonctionnel dans un dump (voir note `get_adc_measurement` L1911-1917 : « produces an error for headsets that are connected but inactive »). **À valider matériellement** |
| Gestion énergie (timer extinction) | `ADC MEASUREMENT` fn 0x10/0x20 (min 0..255) — implémentation `settings_templates.py:ADCPower` (L1619-1629, « Power Management ») | ✓ | ✓ | ⚠️ incertain : Solaar ne l'a pas résolu sur le dump 0ABA (rien affiché) ; le pattern est établi sur G733/G933 (dumps : « Zarządzanie energią (saved): 30 », « Power Management (saved): 30 ») |
| LED / mute / mix / volume / EQ avancé / LogiVoice | — | ✗ | ✗ | **Absents du dump 0ABA** — aucun feature `HEADSET_*`/`MIXER_*`/`LOGIVOICE` (`hidpp20_constants.py` L193-234) |

### 2.2 Exigé par G HUB → indisponible sur Linux (pas de feature HID)

Ce que G HUB expose pour le PRO X et qui **n'a pas de feature HID++ 2.0 sur 046d:0ABA** :
**volume / mix (music vs voice) / mute micro / EQ paramétrique « G HUB » / LogiVoice
(ainr, gate, compression) / stats d'exposition au bruit.** Sources : les ids de features
existent dans le catalogue (`hidpp20_constants.py` : `HEADSET_VOLUME 0x0200`,
`HEADSET_EQ 0x0201`, `HEADSET_MIC_MUTE 0x0601`, `HEADSET_MIX 0x0609`,
`HEADSET_NOISE_EXPOSURE 0x060D`, `MIXER_AUDIO 0x0800`, `LOGIVOICE 0x0900`…) mais ces
features sont portées par la génération **Centurion** (PRO X 2, G522) — cf. dump
`PRO X 2 LIGHTSPEED 0AF7.text` (features 0x0100/0x0101/0x0104/0x0602/0x0604/0x0636) —
et ne sont **pas** émises par le firmware 0ABA selon le dump Solaar.
⚠️ incertain : G HUB pilote le PRO X (0ABA) de la même manière que tous ses casques —
il communique par la même interface HID 0ABA (pas de process Windows-only connu) ; si
G HUB arrive à mixer/muter le PRO X, il le ferait par 0x0ABA avec des fonctions non
documentées de 8310/8300/1F20 ou des features cachées (flag `hidden`, cf.
`ENABLE_HIDDEN_FEATURES 0x1E00` dans `hidpp20_constants.py`). **GAP** : aucun dump
0ABA de G HUB public connu (rechercher un `solaar show` / capture G HUB sur 0ABA ;
`0x1E00` est une piste de probe).

### 2.3 Dongle C541

`Solaar/docs/devices/Lightspeed Receiver C541.txt` : dongle Lightspeed, 1 device apparié
sur 1 max, notifications « wireless, software present (0x000900) ». Protocole de
réception = HID++ 1.0 registre-compatible Unifying (Solaar
`base_usb.py:LIGHTSPEED_RECEIVER_C541` L175 ; OpenLogi `receiver.rs` L100-104 « verified
with a G915 (WPID 0x407c) » — ⚠️ incertain : la vérification OpenLogi est faite avec un
G915 et non un casque ; le dongle C541 lui-même répond aux mêmes registres, le casque
est寻 adressé en slot 1, et les features 8310/8300/1F20 sont **sur le casque**
(0ABA), pas sur le dongle). OpenLogi issue #512 : C541 = « #1679 open, Windows-tested »
(⚠️ incertain : non mergé côté OpenLogi au moment de cette recherche ; Solaar le
supporte).

**Conclusion PRO X pour HIDra** : surface HID brute = **EQ + sidetone (+ batterie ADC à
valider)** ; tout le reste de la fiche G HUB est hors portée sans G HUB (GAP §2.2).
C'est volontairement très étroit : la génération PRO X « 1 » n'a pas les features audio
de la génération Centurion.

## 3. G502 X — souris, **PID non confirmé** (ticket #7)

⚠️ Aucun PID inventé. Ce que nous savons de la **structure UBS standard** que la souris
laisse prévoir, via les références directes du même produit dans les dumps locaux :

- **G502 X câblée, `046d:c099`** (dump local réel : `Solaar/docs/devices/G502 X C099.txt`,
  Solaar 1.1.7) : HID++ 4.2, polling 1 ms, **22 features** : ROOT, FEATURE SET,
  DEVICE FW VERSION (BL1 59.00.B0002 / U1 60.00.B0009), DEVICE NAME (« G502 X »),
  RESET {0020}, DFUCONTROL SIGNED {00C2}, `HIRES WHEEL {2121}` V1,
  `ADJUSTABLE DPI {2201}` V2 (1600 dans le dump), `REPORT RATE {8060}` V0 (1 ms),
  `ONBOARD PROFILES {8100}` V0 (mode On-Board, Enable), `MOUSE BUTTON SPY {8110}` V0,
  + 11 features internal/hidden (1801/1802/1805/1806/1875/18A1/18B1/18C0/1E00/1E22/1EB0).
  « Battery status unavailable. » → **pas de feature batterie en câblé**.
  ⚠️ incertain : si c099 est bien **notre** G502 X (la « X » sans « Plus »), à confirmer
  par `lsusb` ; la G502 X LIGHTSPEED a un PID distinct (pas c099) et passe par un dongle
  (C547 ou C545 — voir plus bas).
- **G502 X PLUS, wpid 4099 / usbid c095** (dump local `G502 X PLUS 4099.txt`) : 32
  features, dont `UNIFIED BATTERY {1004}` V3 (77 %), `ADJUSTABLE DPI {2201}` V2,
  `HIRES WHEEL {2121}`, `RGB EFFECTS {8071}` V2 + `PER KEY LIGHTING V2 {8081}` V2
  (éclairage A-H = pattes de la roue), `ONBOARD PROFILES {8100}` (mode On-Board),
  `MOUSE BUTTON SPY {8110}`, `REPORT RATE {8060}`, `FORCE PAIRING {1500}`,
  `DFU {00D0}` V3. C'est la variante Lightspeed (+ RGB) ; elle **ajoute** la batterie et
  le RGB par rapport à la câblée.
- Format de profils : `PROFILE_TYPE_G502X 0x05` est le layout 0x8100 de la G502 X —
  libratbag `src/hidpp20.c` L1818, accepté par `hidpp20_onboard_profiles_validate`
  (L2238-2242) ; le layout commun 16-bit contient `custom_animation_index` annoté
  « G502X Plus, G705 » (`src/hidpp20.h` L1853) et le nom du profil (`char txt[16*3]`,
  UTF-16). Corroboré par la note de recherche https://github.com/mevdschee/logirgb/blob/main/research/8100-onboard-profiles.md
  (« 5 \| G502X \| G502 X, G502 X PLUS, G705 ») et par
  https://github.com/mtaelp/g502-hub-windows/blob/main/docs/protocol.md §0.2
  (« 4 \| G915, G502 X wired c099 » — ⚠️ incertain : cette doc attribue 4 au câblé,
  libratbag dit 5 ; trancher par lecture du byte `profile_format` du dump de features
  de notre device, qui répond à fn 0x00 — le dump local c099 ne l'affiche pas).
- `MOUSE_BUTTON_SPY {8110}` est **le** feature pour intercepter les boutons firmware-only
  (sniper, shift DPI, forward/back thumb) invisibles d'evdev :
  https://github.com/libratbag/libratbag/issues/1831 (protocole complet rétro-ingéniéré :
  fn0 count, bitmap 16-bit BE des boutons pressés, notification non sollicitée swid 0 ;
  avertissement EVIOCGRAB : un grab evdev sur l'interface kbd bloque la lecture hidraw
  partagée) ; ⚠️ incertain : certains devices (MX518) n'émettent qu'après un « start spy »
  (comment pfps dans la même issue) — à tester sur la G502 X (le gist myaiexp §0.2
  applique `0x8110.startSpy()` au boot sur sa G502 X).
- Lecture/écriture des profils : même mécanique 0x8100 fn 0x00/0x50/0x60/0x70/0x80 que
  §1.2 (`hidpp20.py:OnboardProfiles`) ; OpenLogi **n'écrira jamais la flash** (« Never
  writes flash » — `OpenLogi/crates/openlogi-hidpp/src/feature/onboard_profiles.rs` L3,
  fonctions uniquement read-only : `get_info`, `get_mode`/`set_mode` (session),
  `get_current_profile`/`set_current_profile`, `read_memory`, `read_directory`,
  `read_profile_name`) ; l'écriture existe côté Solaar (fn 0x60/0x70/0x80 + CRC16,
  `hidpp20.py` L1718-1728).
- DPI/polling : `ADJUSTABLE DPI {2201}` V2 (lecture « Sensitivity (DPI) (saved): 1600 »)
  et `REPORT RATE {8060}` (1/2/4/8 ms ; la 500 µs/250 µs n'apparaît que sur les devices
  avec `EXTENDED_ADJUSTABLE_REPORT_RATE {8061}`, absente des deux dumps G502 X) —
  `hidpp20.py:get_polling_rate` (L2125-2135).
- ⚠️ incertain : la G502 X Lightspeed (non « Plus ») **n'a pas de dump local**. Sa liste
  de features est attendue ≈ c099 + `UNIFIED BATTERY {1004}` (comme le montre le
  delta c099→4099) + RGB éventuel ; ⚠️ la version Lightspeed n'est **pas** dans
  `Solaar/lib/logitech_receiver/descriptors.py` (seuls C08D « G502 Lightspeed » et
  4099 « G502 X PLUS » y sont) — Solaar la supporte par découverte runtime.
  OpenLogi a **testé** la G502 X sur C547 : issue AprilNEA/OpenLogi#512 — « c547 | G915,
  G502 X / PLUS | Recognized; #574 merged; **G502 X tested in #459** ».
  ⚠️ incertain (GAP pour le ticket #7) : PID exact + wpid de la G502 X LS non « Plus » ;
  dongle associé C547 vs C545 (C545 = « Unconfirmed | Hardware report needed » dans
  OpenLogi#512 ; Solaar le liste, `base_usb.py:LIGHTSPEED_RECEIVER_C545` L176).

**Gaps G502 X à confirmer par le ticket #7 (PID) :** PID + wpid réels ; dongle exact ;
présence de `MOUSE_BUTTON_SPY` sur la LS ; format de profils 3 vs 5 sur notre firmware ;
batterie (1004 ?) ; RGB (8071 ?). Rien de tout cela n'est supputable — le pattern de
découverte runtime (root ping → feature set) est le même et couvre l'essentiel.

## 4. Transports, réception et permissions — fondations R1

| Sujet | Fait | Source |
|---|---|---|
| Dongles G = HID++ 1.0 Unifying-compatible | C539/C53A/C53D/C53F/C541/C545/C547 routés comme Unifying (C548 = Bolt, seul à différer) | Solaar `base_usb.py` L148-178 ; OpenLogi `receiver.rs` L57-118 ; https://openlogi.org/hidpp/receivers |
| Index 0xFF device direct / slots 1..6 sur dongle | — | `OpenLogi/crates/openlogi-hidpp/src/receiver/unifying.rs` ; doc mtaelp §1 ; perihub doc (noyau met 0xFF) |
| Notifications dongle 0x41 (connect/disconnect, wpid, flags) | payload : proto type (eQUAD), device-info byte (kind + flags), wpid LE | OpenLogi doc « The 0x41 connection notification » ; `Solaar/…/notifications.py` L176-236 |
| Swid | choisir un id libre (0xB Solaar, 0x1 noyau, 0xD G HUB, 0xF firmware, 0x8 libratbag, 0x7 OpenRGB, 0xA LGSTrayEx) | `Solaar/base.py` ; doc mtaelp §1 |
| udev rule rootless | `42-logitech-unify-permissions.rules` : `TAG+="uaccess"` sur hidraw 046d* ; option plugdev | `Solaar/rules.d/` |
| Conflit driver noyau | `hid-logitech-dj` claime C541/C545 (ex. logs udev « logitech-djreceiver … C541 ») et crée input synthétiques ; C547 non claimed (reste `hid-generic`) ; devices câblés C33E/C099 non claimés par `hid-logitech-hidpp` (pas d'entry) | libratbag#1178 (logs) ; doc mtaelp §0.1 (c08b : « hid-logitech-hidpp.c has no c08b entry ») ; dumps locaux |
| Centurion (PRO X 2, G522) — hors périmètre device mais à ne pas briser | reports 0x50 (addressed, device_addr au [1]) / 0x51 (non addressed), frame 64 B, bridge 0x0003, features 0x0100-0x010A core + 0x0200/0x0201/0x020D/0x020E/0x0213 audio + 0x06xx + 0x09xx LogiVoice + 0x0634/0x0636 profils/EQ on-board | `Solaar/lib/logitech_receiver/base.py` L99-123, `centurion.py` (tout le fichier), `centurion_constants.py` (CENT_PP_BRIDGE=0x0003), `PRO X 2 LIGHTSPEED 0AF7.text` |

### 4.1 Gaps communs (documentés, non résolus)

1. **GAP — signification exacte de « UBS/LFK »** : aucune source publique ne définit
   ces acronymes (recherche Solaar/OpenLogi/noyau/web négative). Tout indique qu'ils
   désignent le stack HID++ 1.0/2.0 + eQUAD (+ Centurion) ; ⚠️ à confirmer auprès de
   l'auteur du ticket. Si un document interne Logitech (« UBS = …, LFK = … ») existe,
   il est non publié.
2. ~~**GAP — layout des profils clavier (format 4)**~~ — **Résolu sur la source
   primaire libratbag** (voir table §1.2, lignes « Profils on-board ») :
   `PROFILE_TYPE_G915 0x04` (`src/hidpp20.c` L1817), layout `union
   hidpp20_internal_profile` + bindings boutons + macros (3 o/instr) + CRC CCITT.
   Reste à **valider matériellement** sur notre C33E (cycle écriture→lecture) avant
   activation dans HIDra ; aucune spec publique Logitech 0x8100 n'existe.
3. **GAP — features audio cachées du 0ABA** : mixer/mute/volume G HUB vs features
   HID++ du 0ABA non réconciliés (§2.2). Probe `ENABLE_HIDDEN_FEATURES 0x1E00` à faire.
4. **GAP — PID G502 X** : traité par #7 (§3).
5. **GAP — stats clavier G915** : analyticsKeyEvents non documenté publiquement (§1.1).
6. ⚠️ incertain — **version du firmware 0ABA** : le dump date d'une session Solaar 1.1.x
   (« Battery status unavailable ») ; les builds récents du PRO X (fw 12.0x+) pourraient
   exposer 0x1004 ou des features supplémentaires — le dump est la seule source locale et
   il faut le re-sonder sur notre machine (`openlogi diag features` ou `solaar show`).
7. ⚠️ incertain — **collection HID du C33E/C099/0ABA** : FF00 vs FF43, numéros d'usage et
   d'interfaces à confirmer par `lsusb -v` (méthode perihub : sonder chaque collection
   par un ping root, https://github.com/hex-dump/perihub/blob/main/docs/protocols/logitech-usb-hidpp.md).

### 4.2 Ce que le ticket #7 (G502 X) pourra réutiliser directement

- Découverte : root ping + feature set (§0.1).
- Batterie : 0x1004 (dump 4099) ; si absente, rien.
- DPI/polling : 0x2201 V2 / 0x8060.
- Profils on-board : lire (Solaar `OnboardProfiles.from_device`), écrire (fn 0x60/0x70/0x80,
  CRC16), format attendu 3 (via dongle) ou 5 (câblé).
- Boutons firmware-only : 0x8110 MOUSE_BUTTON_SPY (bitmap, notification non sollicitée ;
  start-spy potentiel au boot — libratbag#1831, gist myaiexp).
- HiRes wheel : 0x2121 (dump c099, multiplier 8, ratchet).
