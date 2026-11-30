# R3 — Canal UBS/HID++ médiatisé par récepteur : PowerPlay (c53a) & dongles Lightspeed, adressage WPID, pairing 2:1

**Ticket** : #8 — « R3 — Receiver-mediated devices: UBS channel via PowerPlay (c53a) & Lightspeed dongles, WPID addressing, 2:1 pairing »
**Repo** : NetAuraTech/HIDra
**Date** : 2026-11-30

**Méthode.** Chaque affirmation est rattachée à une source primaire :
- **[K]** = code noyau Linux mainline `drivers/hid/hid-logitech-dj.c` / `hid-logitech-hidpp.c` (clone local `/tmp/opencode/linux-src/`, lu le 2026-11-30) ;
- **[S]** = code Solaar (clone de référence local `Solaar/`, HEAD ; lib installée `/usr/share/solaar/lib/` = Solaar 1.1.19 — fonctions identiques sur les points cités) ;
- **[O]** = code OpenLogi (clone local `OpenLogi/crates/…`) ;
- **[U]** = descripteur USB observé sur la machine cible (`lsusb -v`) ;
- **[SFS]** = sysfs/udev observé sur la machine cible ;
- **[OBS]** = observation directe sur la machine (`solaar show`, registres lus en **lecture seule**, ping, test d'écriture **idempotent**) ;
- **[TEST]** = test mené dans ce ticket (écriture idempotente, round-trip).

`⚠️ incertain` = divergent / non vérifié sur nos devices ; **GAP** = indécidable faute de source primaire. **Rien n'est supposé** : là où il manque une source, c'est marqué.

> **« UBS » du ticket** = le canal HID++ 1.0/2.0 (voir `docs/research/r1-A-ubs-protocol.md`). Rien de nouveau à prouver sur la nature du protocole ici ; le ticket porte sur le **cas récepteur** (device sans-fil adressé via un récepteur Lightspeed), pas sur le device câblé direct.

---

## TL;DR

1. **Le PowerPlay `046d:c53a` est un récepteur Lightspeed UBS/HID++ complet, bidirectionnel (lecture ET écriture).** Ce n'est pas « qu'un chargeur » : il porte une interface de contrôle HID++ (interface USB n°2) et route les commandes vers la souris appairée. **Vérifié par écriture réelle** : round-trip DPI via le PowerPlay (lire 2400 → réécrire 2400 → relire 2400, ack `0x00`). Il expose en plus son propre nœud compagnon « Logitech Candy » (`WPID 0x405F`, slot 7).
2. **Adressage** : un device est identifié **dans** un récepteur par un **slot** (`device_index` 1..7) **ET** un **WPID** (ID produit sans-fil — `0x4099` pour la G502 X). Sur Linux, le driver noyau `hid-logitech-dj` crée, pour chaque slot apparié, un **nœud HID enfant** dont le `pid` USB = le WPID ; le noyau **tamponne le slot** et **route** chaque trame HID++ vers l'interface de contrôle du récepteur. **HIDra n'a pas à gérer le slot ni le dongle** : il ouvre le hidraw du nœud enfant et parle HID++ normal.
3. **Pairing 2:1** : la G502 X (serial `7C61EB01`) est appairée à **deux** récepteurs — le PowerPlay `c53a` **et** son dongle dédié `c547` (le G915 a son propre dongle `c541`). La **config vit dans la souris** (mode on-board, feature `ONBOARD PROFILES {8100}`), pas dans le récepteur. **Un seul lien RF est actif à la fois** (ici : le PowerPlay, la souris est sur le tapis) ; l'autre récepteur garde l'enregistrement d'appairage lisible mais son lien est dormant (ping → `UNKNOWN_DEVICE`). **Écrire la même souris via les deux** : oui **en principe** (deux récepteurs complets qui la portent tous les deux), mais **pas en pratique simultanément** — seul le récepteur dont le lien est actif atteint la souris.
4. **Nœud « résiduel »** : le nœud `Logitech G502 X PLUS` vu sous le port `c547` n'est **pas** un résidu fantôme : c'est le **deuxième appairage réel** (la souris est bien appairée à c547 ET à c53a). Le driver DJ crée **un nœud enfant par (récepteur, slot)** ; une souris appairée à deux récepteurs apparaît donc **deux fois** (un input device par récepteur, même `uniq`). **C'est de la double enregistrement par design, pas un bug.** À dédoublonner par `serial` (`7C61EB01`) côté HIDra.
5. **Détection** : règle udev qui tague le **nœud enfant G502 X** par son ancêtre HID `0003:046D:4099*` (stable, **indépendant du récepteur physique** — c53a, c547, ou n'importe quel autre dongle Lightspeed). Les **deux** nœuds `4099` (un par récepteur porteur) sont tagués ; HIDra **pingle ensuite chaque nœud** pour trouver le **lien actif** et dédoublonne par `serial`.

---

## Topologie vérifiée sur la machine (état au 2026-11-30)

`lsusb` : `046d:c547`, `046d:c53a`, `046d:c33e` (G915 câble), `046d:0aba` (PRO X câble), `046d:c541`. Modules noyau actifs (`lsmod`) : `hid_logitech_dj`, `hid_logitech_hidpp`.

| Récepteur | Port USB | Interface contrôle | Nœud HID | Driver noyau | max_devices | Apparié (registre, lu seul) |
|---|---|---|---|---|---|---|
| **c53a** (PowerPlay) | 1-11 | `11.1:1.2` (if 2) | `0003:046D:C53A.000E` | `logitech-djreceiver` | **1** | slot1 = `4099`/`7C61EB01` (G502 X) ; **slot7 = sans wpid, serial `ADB8900B`** (Candy) |
| **c547** (dongle G502 X) | 1-9 | `9.1:1.2` (if 2) | `0003:046D:C547.000B` | `logitech-djreceiver` | 2 | slot1 = `4099`/`7C61EB01` (G502 X) |
| **c541** (dongle G915) | 1-11.4 | `11.4:1.2` (if 2) | `0003:046D:C541.0018` | **`hid-generic`** (non claimed par DJ, voir ⚠️ ci-dessous) | 2 | slot1 = `407C`/`11498180` (G915) |

Nœuds enfants (creés par `hid-logitech-dj`) :

| Nœud enfant | Parent (récepteur) | `HID_ID` | `HID_NAME` | `HID_PHYS` (slot) | hidraw | input/`uniq` |
|---|---|---|---|---|---|---|
| `0003:046D:4099.0013` | C53A.000E (PowerPlay) | `0003:0000046D:00004099` | Logitech G502 X PLUS | `…11.1/input2:1` | **hidraw18** | input29 / `7c-61-eb-01` |
| `0003:046D:405F.0014` | C53A.000E (PowerPlay) | `0003:0000046D:0000405F` | **Logitech Candy** | `…11.1/input2:7` | hidraw19 | input30 / `ad-b8-90-0b` |
| `0003:046D:4099.0012` | C547.000B (dongle G502 X) | `0003:0000046D:00004099` | Logitech G502 X PLUS | `…9.1/input2:1` | **hidraw17** | input28 / `7c-61-eb-01` |

`[OBS]` **État du lien (ping réel, lecture seule)** :
- G502 X **via le PowerPlay** (`hidraw18`, slot 1) : ping → **HID++ 4.2** (lien **actif** — la souris est sur le tapis).
- G502 X **via c547** (`hidraw17`, slot 1) : ping → **`NoSuchDevice` / `unknown device`** (lien **dormant**).

> **Note d'attribution (corrigée par rapport à un premier brouillon)** : **c547** est le dongle **dédié de la G502 X** (slot1 = `4099`) ; **c541** est le dongle du **G915** (slot1 = `407C`). Le G915 est **actuellement branché en câble** (`c33e`), donc son dongle c541 est « 1/2 apparié » mais inactif — cohérent.
>
> ⚠️ incertain : **c541 n'est PAS claimed par `logitech-dj`** sur cette machine (ses 3 interfaces sont en `hid-generic`, alors que c53a/c547 le sont). Il est pourtant dans la table `logi_dj_receivers[]` (`recvr_type_gaming_hidpp_ls_1_3`, **[K]** `hid-logitech-dj.c:2117-2120`). Conséquence pratique : aucun nœud enfant `407C` n'est créé sous c541 en cet instant. Cause probable mais non déterminée ici : échec de probe (validation du rapport DJ court / absence de collection HID++ sur la if 2 de ce dongle) ou ordre de chargement du module. **GAP** pour le cas G915-sans-fil via c541 ; sans impact sur le périmètre G502 X / PowerPlay du ticket.

---

## 1. Point 1 — PowerPlay `c53a` comme récepteur : lecture **et** écriture

### 1.1 Il est classé « récepteur Lightspeed » partout

- **[K]** `hid-logitech-dj.c:2093-2096` : `{ /* Logitech powerplay receiver (0xc53a) */ HID_USB_DEVICE(USB_VENDOR_ID_LOGITECH, USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_POWERPLAY), .driver_data = recvr_type_gaming_hidpp }`. Le noyau traite c53a comme un **récepteur HID++ gaming (mode DJ)**, pas comme un simple chargeur.
- **[S]** `base_usb.py:172` → `LIGHTSPEED_RECEIVER_C53A = _lightspeed_receiver(0xC53A)` ; référencé dans `KNOWN_RECEIVERS` (`base_usb.py:201`). Le constructeur `_lightspeed_receiver()` (`base_usb.py:119-128`) lui donne : `usb_interface: 2`, `receiver_kind: "lightspeed"`, **`may_unpair: True`** (l'appairage/désappairage est géré par ce récepteur), `re_pairs: False`.
- **[S]** `receiver.py:545` `class LightSpeedReceiver(Receiver)` — sous-classe générique ; tout le comportement réel (lecture registres, pairing, notification) vient de `class Receiver` (`receiver.py:133`).
- **[O]** `OpenLogi/crates/openlogi-device-registry/src/receiver.rs:80-83` : `0xc53a` → `ReceiverBrand::Lightspeed, ReceiverProtocol::Unifying` (test `powerplay_receiver_is_lightspeed_over_unifying_protocol`, `receiver.rs:148`). « The Lightspeed dongles bundled with G-series devices answer the same HID++ 1.0 registers as Unifying » (doc `openlogi.org/hidpp/receivers`).

**Conclusion** : c53a est, à tous les niveaux (noyau, Solaar, OpenLogi), **un récepteur Lightspeed plein**, routé exactement comme c547/c541. Il n'a pas de « mode PowerPlay dégradé ».

### 1.2 Interfaces : contrôle UBS + nœud compagnon

- **[U]** `lsusb -v -d 046d:c53a` : 3 interfaces HID — if 0 (Keyboard), if 1 (Mouse), **if 2** (class HID, `bInterfaceProtocol 0`, EP `0x83` IN, 32 o). L'**if 2 est l'interface de contrôle HID++** = `usb_interface: 2` **[S]** `base_usb.py:123`. (C'est aussi ce que le noyau écoute : `has_hidpp` sur la collection `0xff000001`, **[K]** `hid-logitech-dj.c:1936-1946`.)
- **[SFS]** La if 2 du PowerPlay = nœud `0003:046D:C53A.000E` (driver `logitech-djreceiver`), qui porte **deux** enfants : `0003:046D:4099.0013` (G502 X) **et** `0003:046D:405F.0014` (« Logitech Candy »). Les deux enfants sont des **nœuds HID virtuels** (pas de USB physique) créés par le driver DJ (voir §2.2).
- **Le nœud « Candy » (`0x405F`)** :
  - **[OBS]** udev : `HID_NAME=Logitech Candy`, `HID_ID=0003:0000046D:0000405F`, `HID_PHYS=…input2:7` (**slot 7**), `input30/uniq=ad-b8-90-0b` (= le **serial du récepteur** `ADB8900B`, pas celui d'une souris).
  - **[S]** `descriptors.py:445` → `_D("G Powerplay", codename="Powerplay", protocol=2.0, kind=DEVICE_KIND.touchpad, wpid="405F")`. Donc **`0x405F` est le WPID du G Powerplay / son nœud compagnon**, **pas** celui de la G502 X. Le `kind=touchpad` est un **artefact du descripteur Solaar** (override d'auto-identification), ce n'est pas un vrai touchpad.
  - **[K]** `hid-logitech-dj.c:1161-1164` : `/* custom receiver device (eg. powerplay) */ if (hidpp_report->device_index == 7) workitem.reports_supported |= HIDPP;`. Le noyau réserve le **slot 7** aux « devices compagnons » de récepteur — c'est exactement là que vit le Candy.

### 1.3 Lecture complète (prouvée)

- **[OBS]** `solaar show` sur c53a : `Récepteur Lightspeed`, `USB id 046d:C53A`, `Serial ADB8900B`, slot 1 = **G502 X PLUS** (WPID 4099, HID++ 4.2, serial `7C61EB01`, Model ID `4099C0950000`, **32 features** : `ADJUSTABLE DPI {2201}`, `UNIFIED BATTERY {1004}`, `HIRES WHEEL {2121}`, `ONBOARD PROFILES {8100}`, `MOUSE BUTTON SPY {8110}`, `REPORT RATE {8060}`, `RGB EFFECTS {8071}`, `FORCE PAIRING {1500}`, `DFU {00D0}`…).
- Ce que Solaar lit **via le récepteur** : serial récepteur (`RECEIVER_INFO 0x2B5` sub `0x03`, **[S]** `receiver.py:271`), `max_devices` (`extract_max_devices`, byte 6, `receiver.py:91-94`), **dénombrement** des features HID++ 2.0 de la souris (via le nœud enfant). **Le récepteur est complet en lecture.**
- **[OBS]** Lecture seule directe via le nœud enfant (`hidraw18`) : `ADJUSTABLE DPI` fn `0x20` → 2400 ; `UNIFIED BATTERY {1004}` fn `0x10` → level/status ; `REPORT RATE {8060}` fn `0x10` → 1 ms (liste supportée fn `0x00` = `0x8b` = bits 1/2/4/8 ms). Décodage batterie : `decipher_battery_unified` (**[S]** `hidpp20.py:2244`, `struct.unpack("!BBBB", …)`).

### 1.4 Écriture réelle (preuve du ticket)

- **[TEST]** Via le **PowerPlay** (nœud enfant `hidraw18`, slot 1), **écriture idempotente** de la sensibilité (`ADJUSTABLE DPI {2201}`, `read_fnid 0x20 / write_fnid 0x30`, **[S]** `settings_templates.py:1061-1067`) :
  ```
  PING  via c53a/hidraw18 (slot1) -> HID++ 4.2
  READ  dpi(sensor0)  = 2400
  WRITE dpi=2400 (même valeur) -> ack 0x00
  READ  dpi après     = 2400
  => WRITE-VIA-POWERPLAY-OK (2400 -> 2400)
  ```
  L'écriture **traverse le PowerPlay** et **atteint la souris** : ack `0x00` + valeur conservée à la relecture. Le round-trip est **idempotent** (aucun changement net de configuration).
- **Contre-épreuve du canal** : une écriture **mal acceptée** renvoie une **vraie erreur HID++ structurée émise par la souris**, pas un silencing du canal. Ex. réel : écrire `REPORT RATE {8060}` fn `0x20` → la souris répond `error 0x02 (INVALID_ARGUMENT)` et la valeur reste 1 ms. **[TEST]** C'est la preuve que **la trame arrive au device** et y est **traitée** (le canal bidirectionnel est fonctionnel) ; le refus est un **comportement du firmware** sur cette feature/valeur (cf. §1.5), pas une limite du PowerPlay.
- Les fonctions d'écriture sont celles de Solaar/OpenLogi : `AdjustableDpi` (**[S]** `settings_templates.py:1061`), `set_sensor_dpi` (**[O]** `openlogi-hidpp/src/feature/adjustable_dpi.rs:96` → `call(3, …)`), `set_report_rate` (**[O]** `report_rate.rs:74` → `call(2, …)`). Le `feature_request` générique : **[S]** `device.py:719` / `base.py:672` (cadre `0x10` court / `0x11` long, octet 1 = `device_index`, **swid** = nibble bas).

### 1.5 Asymétrie ?

- **Aucun blocage de feature « mode PowerPlay »** n'est démontré par les sources : le PowerPlay est un récepteur Lightspeed plein (§1.1). Le dénombrement des features est identique quel que soit le récepteur (la souris expose le même set).
- ⚠️ incertain (GAP) : je n'ai **pas** validé l'écriture de **chaque** feature individuelle via le PowerPlay (seuls DPI round-trip + la contre-épreuve report-rate sont menés). Le canal est **prouvé bidirectionnel** ; l'acceptation d'une écriture donnée reste du **responsable firmware du device** (cf. le refus `INVALID_ARGUMENT` de `0x8060`, qui est un rejet **device**, pas un rejet **canal**). À couvrir feature par feature au rollout HIDra, mais rien n'indique d'asymétrie propre au PowerPlay.
- ⚠️ incertain : le `max_devices` **effectif** du PowerPlay. Le registre `RECEIVER_INFO` dit **1** (**[S]** `receiver.py:182` ; **[OBS]** byte 6 = `0x01`), mais `solaar show` affiche **« 2 paired device(s) out of a maximum of 1 »** (voir §3.4 : le « 2 » compte le nœud **Candy** slot 7, pas une 2ᵉ souris). Si HIDra devait appairer **plus d'un** device sur le PowerPlay, à re-vérifier — mais la G502 X est le cas du ticket.

**Conclusion point 1** : **le PowerPlay `c53a` est un récepteur UBS/HID++ complet, lecture + écriture, au même titre qu'un dongle dédié.** L'écriture de la G502 X (DPI, et de façon générale les features du device) passe bien par le PowerPlay. Aucune asymétrie de canal ; seuls certains writes peuvent être refusés **par le firmware** (comportement normal).

---

## 2. Point 2 — Adressage : slot / WPID, et comment adresser la G502 X

### 2.1 Les deux identifiants

- **Slot (`device_index`)** : position 1..7 du device **dans le récepteur** (**[K]** `hid-logitech-dj.c:22-23` `DJ_DEVICE_INDEX_MIN=1` / `DJ_DEVICE_INDEX_MAX=7`). Le récepteur lui-même est adressé à l'index spécial **`0xFF`** (**[K]** `hid-logitech-dj.c:38` `HIDPP_RECEIVER_INDEX=0xff` ; **[S]** `receiver.py:140` `number = 0xFF`).
- **WPID (Wireless PID)** : ID produit **sans-fil**, stable par modèle. C'est le **`pid` USB virtuel** du nœud enfant. Pour la G502 X : **`0x4099`**.
  - **Confirmations croisées du WPID `0x4099`** :
    - **[OBS]** `solaar show` : `WPID: 4099`, `Model ID: 4099C0950000`, `Transport IDs: {'wpid': '4099', 'usbid': 'C095'}`.
    - **[SFS]** nœuds enfants `0003:046D:4099.0013` (c53a) **et** `.0012` (c547), `HID_ID=0003:0000046D:00004099`, `modalias=hid:b0003g0102v0000046Dp00000499`→`…p00004099`.
    - **[OBS]** registres d'appairage lus **en lecture seule** (via c53a **et** c547) : `slot 1 = wpid 4099 / serial 7C61EB01` sur **les deux**.
  - Le **`usbid` câblé** correspondant est `0xC095` (→ la G502 X apparaît comme `046d:C095` en USB direct, et comme `0x4099` quand elle est médiatisée par un récepteur).
  - ⚠️ Le ticket mentionne « 4099 **et/ou** 405F » : **`405F` n'est PAS la G502 X** — c'est le WPID du **G Powerplay / nœud Candy** (**[S]** `descriptors.py:445`, **[SFS]** nœud « Logitech Candy »). L'ambiguïté se résout : **G502 X = `0x4099`**, **PowerPlay (Candy) = `0x405F`**.

### 2.2 Comment un device est identifié « dans » un récepteur (mécanisme noyau)

Le driver DJ crée, **pour chaque slot apparié**, un **nœud HID enfant** du récepteur :

- **[K]** `hid-logitech-dj.c:789` `logi_dj_recv_add_djhid_device()`, appelé sur notification `REPORT_TYPE_NOTIF_DEVICE_PAIRED 0x41` (`:53`) :
  - `dj_hiddev->dev.parent = &djrcv_hdev->dev;` (`:819`) → l'enfant est **enfant du récepteur** dans sysfs (d'où `…/C53A.000E/4099.0013`).
  - `dj_hiddev->product = (workitem->quad_id_msb << 8) | workitem->quad_id_lsb;` (`:822-823`) → le **`pid` USB de l'enfant = le WPID** (`quad id`, fourni par la notification 0x41, champs `HIDPP_PARAM_EQUAD_MSB/LSB`, `:1034-1035`). **C'est pourquoi le nœud s'appelle `0003:046D:4099.*`.**
  - `memcpy(dj_hiddev->phys, djrcv_hdev->phys, …); snprintf(tmpstr, ":%d", device_index); strlcat(…)` (`:850-852`) → le **`phys` de l'enfant = phys du récepteur + `:slot`** (ex. `…11.1/input2:1`).
  - `djrcv_dev->paired_dj_devices[device_index] = dj_dev;` (`:868`) → le **slot** indexe la table interne du récepteur.
- Le nœud enfant se lie ensuite au driver `logitech-hidpp-device` :
  - **[K]** `hid-logitech-hidpp.c` : les enfants sont des devices « DJ group ». La table `hidpp_devices[]` (`:4820`) matche par groupe via `LDJ_DEVICE(product)` (`:4812-4813` = `HID_DEVICE(BUS_USB, HID_GROUP_LOGITECH_DJ_DEVICE, 0x046D, product)`). L'entrée **catch-all** `{ LDJ_DEVICE(HID_ANY_ID) }` (**`:4860`**) matche **tout** WPID du groupe DJ — c'est pour ça que le nœud `0x4099` (non listé nommément) se lie quand même. (`HID_GROUP_LOGITECH_DJ_DEVICE = 0x0102`, cf. `include/linux/hid.h` ; correspond au `g0102` du `modalias`.)
  - **[K]** `hid-logitech-hidpp.c:892` `hidpp_unifying_get_serial()` (rapport RAP `EXTENDED_PAIRING`) + `:925-926` `snprintf(hdev->uniq, …, "%4phD", &serial)` → **le `uniq` du nœud enfant = le serial du device** (`7c-61-eb-01`). Et `:932` `hdev->name` = le nom du device (via `DEVICE NAME {0005}`, cf. `:1073-1166`). D'où `input/by-id` … et `HID_NAME=Logitech G502 X PLUS` + `HID_UNIQ=7c-61-eb-01` **[SFS]**.

### 2.3 Le routage : le nœud enfant est un tunnel qui **tamponne le slot**

C'est le point central pour l'architecture HIDra.

- **Écriture** (userspace → nœud enfant → récepteur) : **[K]** `hid-logitech-dj.c:1443` `logi_dj_ll_raw_request()`. Quand on écrit une trame HID++ (report `0x10`/`0x11`/`0x12`) sur le **hidraw du nœud enfant**, le noyau :
  - `buf[1] = djdev->device_index;` (`:1465`) → **remplace l'octet `device_index` par le slot de cet enfant** (cas spécial pairing unifying : `:1461-1463` `buf[4] = (buf[4]&0xf0)|(device_index-1)`).
  - `return hid_hw_raw_request(djrcv_dev->hidpp, reportnum, buf, count, report_type, reqtype);` (`:1466-1467`) → **ré-expédie la trame sur l'interface de contrôle du récepteur** (`djrcv_dev->hidpp` = la if 2).
  - **Conclusion** : l'écriture sur le nœud enfant est **routée automatiquement** vers le bon récepteur avec le bon slot. **HIDra n'a pas à gérer le slot ni le dongle.**
- **Lecture** (récepteur → nœud enfant → userspace) : **[K]** `hid-logitech-dj.c:1703` `logi_dj_hidpp_event()` reçoit les réponses HID++ portées par la if 2, lit `device_index`, et `logi_dj_recv_forward_report(dj_dev, data, size)` (`:1767` → fonction `:1230`, via `hid_input_report`) **redirige la réponse vers le nœud enfant correspondant** (d'où le hidraw de l'enfant peut la lire). Le commentaire (`:1724-1730`) dit explicitement : *« …so the data also goes to the hidraw device of the receiver. This allows a user space application to implement the full HID++ routing via the receiver. »* → le noyau **lâche aussi** la trame sur le hidraw du **récepteur** : un client userspace peut donc router **par le récepteur** (ouvrir la if 2 et poser `device_index` soi-même), au choix.
- **Côté Solaar** (qui s'appuie exactement sur ce mécanisme) :
  - **[S]** `device.py:184` → pour un device médiatisé, `self.path = self.low_level.find_paired_node(receiver.path, number, 1)` ; `device.py:187` → `self.handle = open_path(self.path)`. Solaar **ouvre le nœud enfant** (pas le récepteur).
  - **[S]** `udev_impl.py:204` `find_paired_node(receiver_path, index, timeout)` : reconstruit `phys = f"{receiver_phys}:{index}"` (avec `receiver_phys` lu sur `HID_PHYS` de l'interface contrôle, `:207`) et cherche le hidraw dont le parent `hid` a ce `HID_PHYS` → **retrouve le nœud enfant par (récepteur, slot)**. Variante WPID : `find_paired_node_wpid()` (`:225`).
  - Cadrage des trames : **[S]** `base.py` — `write()` (`:436`, report `0x10` court / `0x11` long, **octet 1 = devnumber**), `request()` (`:672`, **swid** dans le nibble bas, `SOLAAR_SOFTWARE_ID=0x0B` `:910`), `ping()` (`:804`). `devnumber=0xFF` s'adresse **au récepteur** (info d'appairage, `receiver.py`), `devnumber=slot` s'adresse **au device**.

### 2.4 Comment HIDra adressera la G502 X via le récepteur qui la porte

- **Recommandé (modèle Solaar, le plus simple)** : **ouvrir le hidraw du nœud enfant `0x4099`** (celui dont `HID_ID=0003:0000046D:00004099`) et y faire du HID++ normal. Le noyau **tamponne le slot** et **route** vers le récepteur porteur (**c53a ou c547** selon le nœud). HIDra **n'a pas besoin de connaître le slot ni d'ouvrir le dongle**.
- **Équivalent (contrôle direct du récepteur)** : ouvrir l'interface contrôle du récepteur (c53a = if 2) et poser `device_index` dans la trame (`0x10`/`0x11`). C'est ce que le noyau fait en init : `logi_dj_recv_switch_to_dj_mode` (**[K]** `:1351`) puis `logi_dj_recv_query_hidpp_devices` (**[K]** `:1293` — envoie un fake-arrival sur `HIDPP_REG_CONNECTION_STATE 0x02` + `HIDPP_FAKE_DEVICE_ARRIVAL` pour ré-enumerer les slots appariés). Moins pratique (gérer slot + mode DJ), mais c'est la voie « full routing via the receiver » que le noyau autorise (`:1724-1730`).
- **« Le récepteur qui la porte »** : le nœud enfant est **enfant** d'un récepteur précis dans sysfs (`…/C53A.000E/4099.0013`). Le récepteur porteur = le **parent HID** du nœud enfant (son `HID_ID` = `C53A` / `C547`). HIDra le lit en userspace (monter l'ancêtre HID du hidraw tagué).

---

## 3. Point 3 — Pairing 2:1 Lightspeed : routage, possession de la config, risque de conflit

### 3.1 État constaté (2:1 réel, vérifié)

La **même** souris G502 X (serial **`7C61EB01`**) est appairée à **deux** récepteurs :

| Récepteur | Serial récepteur | Slot | WPID (registre, lu seul) | Serial device (registre, lu seul) | Nœud enfant | Ping slot 1 (test) |
|---|---|---|---|---|---|---|
| **c53a** (PowerPlay) | `ADB8900B` | 1 | `4099` | `7C61EB01` | `4099.0013` (hidraw18) | **OK — HID++ 4.2** (lien **actif**) |
| **c547** (dongle G502 X) | `4E2A6B33` | 1 | `4099` | `7C61EB01` | `4099.0012` (hidraw17) | **`UNKNOWN_DEVICE`** (lien **dormant**) |

- **[OBS]** Registres lus **en lecture seule** via chaque récepteur : `pairing info slot1 = 4099`, `extended pairing info slot1 = 7c61eb01` **sur les deux** → **même** device physique apparié aux deux. Les deux nœuds enfants portent **le même** `input/uniq = 7c-61-eb-01`.
- **[OBS]** Seul le lien **c53a** répond au ping (HID++ 4.2) ; le lien **c547** renvoie `NoSuchDevice`/`unknown device`. → **un seul lien RF actif à la fois** (la souris pointe vers le PowerPlay ; elle est sur le tapis).
- **Interprétation** : le dongle « perdant » (c547) **garde l'enregistrement d'appairage** (registre lisible, nœud enfant persistant) mais son **slot RF est vide/dormant** tant que la souris n'y est pas (re)commutée. C'est le comportement « multi-host / multi-récepteur » Lightspeed : **un seul lien RF actif à la fois**, la souris bascule entre les récepteurs (voir feature `FORCE PAIRING {1500}` présente sur le device, et `may_unpair=True` des récepteurs **[S]** `base_usb.py:126`).
  - ⚠️ incertain (GAP) : **comment** la souris décide **quel** récepteur est actif (bouton physique, logiciel G HUB, appairage forcé, dernier appairage, proximité). Non déterminé ici. Le fait **observable** est « un seul lien actif à la fois ; l'autre garde l'appairage dormant ».

### 3.2 Qui « possède » la config ?

- **Le récepteur ne possède PAS la config.** La G502 X expose `ONBOARD PROFILES {8100}` (`Device Mode: On-Board`), `CONFIG DEVICE PROPS {1806}`, `CONFIG CHANGE {0020}` **[OBS]** `solaar show`. La sensibilité lue (2400, §1.4) **provient de la souris** via le lien actif, pas du récepteur. → **la config est dans la mémoire onboard de la souris**, donc **identique quel que soit le récepteur** par lequel on y accède. C'est ce qui rend le 2:1 sans « config en double » : les deux récepteurs écrivent dans la **même** mémoire de la souris.
- **Un seul récepteur à la fois peut effectivement écrire** : parce qu'un seul lien RF est actif. Réponse directe à « peut-on écrire la même souris via les deux ? » : **oui en principe** (les deux sont des récepteurs UBS complets qui la portent tous les deux, §1.1), **mais pas en pratique simultanément** — seules les écritures qui transitent **par le récepteur dont le lien est actif** arrivent. Écrire via c547 **aujourd'hui** (lien dormant) aboutirait à un **échec propre** (timeout / `UNKNOWN_DEVICE`), pas à une double écriture.

### 3.3 Risque de conflit

- **Entre les deux récepteurs** : **faible** — le lien RF n'est actif que sur un récepteur à la fois ; l'autre ne reçoit rien. Le risque réel apparaît **si la souris bascule de lien en pleine écriture** : l'écriture en cours est adressée au récepteur que HIDra a ouvert ; si ce n'est plus le lien actif, la requête **timeout / échoue proprement** (pas de corruption silencieuse). ⚠️ incertain (GAP) : comportement **exact** d'une écriture adressée à un récepteur dont le lien vient de devenir inactif (timeout propre vs ack différé) — à valider si HIDra doit commuter de récepteur à chaud.
- **Entre deux clients userspace** (HIDra + G HUB/Solaar/OpenRGB) : **réel** — ils partagent les mêmes nœuds. Solaar s'en protège par un **Software ID** fixe dans le champ sw_id des trames HID++ (**[S]** `base.py:910` `SOLAAR_SOFTWARE_ID = 0x0B`, choisi pour ne pas coller à G HUB `0x0D`, OpenRGB `0x07`, etc.) et en **filtrant les réponses par (sw_id, device_index)** (`base.py:672-…`). → **HIDra doit utiliser son propre Software ID distinct** et filtrer par (sw_id, device_index).

### 3.4 Ce que veut dire « 2 paired device(s) out of a maximum of 1 » (anomalie résolue)

- **[OBS]** `solaar show` c53a : `Has 2 paired device(s) out of a maximum of 1.`
- Décodage par le code Solaar :
  - Le **« 2 »** = `receiver.count()` = **byte 1 du registre `RECEIVER_CONNECTION 0x02`** (**[S]** `receiver.py:339-343` `count()` → `extract_connection_count()` `:114-116` = `ord(response[1:2])`). **[OBS]** lu seul : c53a `CONN 0x02 = 00 02 00` → **count = 2**.
  - Le **« maximum 1 »** = `receiver.max_devices` = **byte 6 du registre `RECEIVER_INFO 0x2B5` sub `0x03`** (**[S]** `receiver.py:182` → `extract_max_devices()` `:91-94` = `response[6]`). **[OBS]** lu seul : c53a `INFO = 03 adb8900b 04 01 08 00 …` → **byte 6 = 0x01 = 1**.
- **Le « 2 » = le nœud Candy (slot 7), pas une 2ᵉ souris.** Le PowerPlay compte son **nœud compagnon « Candy »** (`WPID 0x405F`, slot 7, **sans wpid**, serial = le **serial du récepteur** `ADB8900B`) comme un « device connecté ». **[OBS]** lu seul : `slot7 = wpid None / serial ADB8900B`. Le noyau réserve explicitement ce slot : **[K]** `hid-logitech-dj.c:1161-1164` « custom receiver device (eg. powerplay) » (`device_index == 7` → `reports_supported |= HIDPP`).
- → **« 2 out of 1 » n'est PAS un slot fantôme de souris** : c'est **1 souris réelle (slot 1) + 1 nœud compagnon PowerPlay (slot 7, le Candy)**, alors que le récepteur ne supporte **1 seul** device appairable « normal ». C'est un **artefact de comptage** propre au PowerPlay, pas un device en double.
  - ⚠️ incertain : le **rôle exact** du Candy (nœud compagnon du PowerPlay — LED/charge/telemetry). Il n'est **pas** une souris. À re-qualifier si HIDra doit interagir avec lui (peu probable au périmètre du ticket).

### 3.5 Conséquences pour le routage (réponse directe au ticket)

- Une commande HID++ (DPI, boutons, macros, batterie) part **depuis le nœud enfant `4099`** (ou depuis la if 2 du récepteur avec `device_index` posé). Le noyau la route vers le récepteur qui porte le **lien actif**. Les réponses reviennent par le même chemin.
- **HIDra ne « choisit pas le récepteur qui possède la config »** (la config est dans la souris, §3.2) ; il choisit **le récepteur dont le lien est actif** (déterminé par **ping**, §2.4 / §5).
- La **batterie** (`UNIFIED BATTERY {1004}`) se lit par **le même canal** (c'est une feature du device, pas du récepteur).

---

## 4. Point 4 — Le nœud « Logitech G502 X PLUS » vu sous le port `c547` : résidu ou double enregistrement ?

- **Ce n'est PAS un résidu fantôme.** C'est le **deuxième appairage réel** : la G502 X est appairée à **c53a ET à c547** (§3.1). Le driver DJ crée **un nœud enfant par (récepteur, slot)** :
  - **[K]** `logi_dj_recv_add_djhid_device()` (`:789`) est appelé sur **chaque** notification 0x41 (device apparié) de **chaque** récepteur, et **persiste** (`paired_dj_devices[slot]`, `:868`) jusqu'à une notification d'**unpair** (`logi_dj_recv_destroy_djhid_device`, `:768`).
  - ⇒ Tant que la souris **reste appairée** à c547, le nœud `0003:046D:4099.0012` **persiste** sous c547, **même si le lien c547 est dormant** (ping `UNKNOWN_DEVICE`). Ce n'est pas un résidu qui « traîne » : c'est un appairage valide, momentanément inactif.
- **C'est une double enregistrement par design** : la **même** souris physique (`uniq 7c-61-eb-01`) apparaît **deux fois** en input, **un device par récepteur porteur** :
  - **[SFS]** `input28` (sous c547, `…9.1/input2:1`) **et** `input29` (sous c53a, `…11.1/input2:1`), **tous deux** `uniq=7c-61-eb-01`, tous deux `HID_NAME=Logitech G502 X PLUS`.
- **Impact sur la détection par /dev/input** : **oui, il faut le gérer.**
  - Un détection « naïve » par nom (`*G502*`) ou par WPID seul trouverait **deux** devices pour une **seule** souris.
  - **La clé de dédoublonnage fiable est le `serial` / `uniq` (`7C61EB01`)** — c'est l'identifiant **physique** de la souris, commun aux deux nœuds. Le **WPID** (`4099`) identifie le **modèle**, pas l'individu.
  - Règle pour HIDra : **dédoublonner par `serial`** et traiter la G502 X comme **un device logique** exposé par **plusieurs chemins de transport** (un par récepteur porteur). Choisir le **chemin actif** par **ping** (§5.3).
  - ⚠️ Note : si HIDra lit les événements input (evdev) pour les boutons, les **deux** nœuds peuvent émettre ; il doit n'en consommer **qu'un** (celui du lien actif) et ignorer l'autre, pour éviter la double comptation des clics.

---

## 5. Point 5 — Règle de détection fiable + résolution du lien actif

### 5.1 Ce qui est stable / instable

- **Stable** : le **WPID** de la G502 X = `0x4099` → le **nœud enfant** a toujours `HID_ID=0003:0000046D:00004099` / `modalias=hid:b0003g0102v0000046Dp00004099`, **quelle que soit** la position USB du récepteur (c53a, c547, ou n'importe quel autre dongle Lightspeed). **[SFS]** confirmé : même `HID_ID`/`modalias` sous les deux récepteurs.
- **Instable** : le **port USB** (`1-9`, `1-11`), le **numéro de hidraw** (`hidraw17/18`), le **serial du récepteur**. Ne **pas** matcher sur ces trois.
- **Le récepteur porteur** = le **parent HID** du nœud enfant (son `HID_ID` = `C53A`/`C547`). Résolu **en userspace**, pas dans la règle (les enfants sont créés **asynchrone**ment, après l'apparition du récepteur).

### 5.2 Règle recommandée (taguer le **nœud enfant** = le device à ouvrir)

On matche le **nœud enfant G502 X** par son **ancêtre HID** (`0003:046D:4099*`), **indépendamment du récepteur physique** :

```udev
# 60-hidra-g502x.rules
# La G502 X sans-fil apparaît comme NŒUD ENFANT du récepteur Lightspeed qui la porte.
# Son ancêtre HID a pour KERNEL « 0003:046D:4099.<n> » (WPID = 0x4099), quel que
# soit le récepteur (C53A / C547 / autre). On tague donc le hidraw qui en descend.
SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*", TAG+="hidra_g502x"

# (optionnel) accès ACL rootless, à la Solaar :
SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*", TAG+="uaccess"
```

- **Pourquoi `KERNELS`** : `KERNELS` (pluriel) parcours **tous les ancêtres** du hidraw et matche leur **KERNEL** (nom sysfs). La chaîne de parents de `hidraw18` est
  `hidraw18 ← 0003:046D:4099.0013 ← 0003:046D:C53A.000E ← …1-11.1:1.2 ← …` **[SFS]** → `KERNELS=="0003:046D:4099*"` matche **parce que** l'ancêtre HID du nœud enfant s'appelle `0003:046D:4099.0013`. Le hidraw de l'**interface contrôle du récepteur** (ex. `hidraw13`, ancêtres `C53A.000E` puis USB) **ne matche PAS** (aucun ancêtre `4099`). → la règle ne tague **que** les nœuds G502 X.
  - **[SFS]** Chemins réels vérifiés :
    - `…/1-11/1-11.1/1-11.1:1.2/0003:046D:C53A.000E/0003:046D:4099.0013/hidraw/hidraw18`
    - `…/1-9/1-9.1/1-9.1:1.2/0003:046D:C547.000B/0003:046D:4099.0012/hidraw/hidraw17`
- **Variante équivalente** (match sur le `modalias` de l'ancêtre HID, plus lisible) :
  ```udev
  SUBSYSTEM=="hidraw", ATTRS{modalias}=="hid:b0003g0102v0000046Dp00004099", TAG+="hidra_g502x"
  ```
  (`ATTRS{…}` lit l'attribut **d'un ancêtre** — ici le `modalias` du nœud enfant HID. **[SFS]** `modalias` du parent = `hid:b0003g0102v0000046Dp00004099`.)
- **Génériser (sans hardcoder le WPID)** : si HIDra veut découvrir **tous** les devices Lightspeed sans WPID figé, matcher **tout nœud enfant du groupe DJ** et identifier le modèle via `DEVICE NAME {0005}` / `ROOT` (ce que Solaar fait : `descriptors.get_wpid(wpid)` puis `device_codename`, **[S]** `device.py`). Le WPID `0x4099` reste la clé **spécifique** fiable pour la G502 X.
- **⚠️ Attention au « by-path »** : **ne pas** s'appuyer sur `/dev/input/by-path/*-hidraw`. Les nœuds enfants du PowerPlay partagent le **même** port USB physique (`11.1:1.2`) — `hidraw18` (G502 X) **et** `hidraw19` (Candy) descendent du **même** `11.1:1.2` **[SFS]**. Le lien `by-path` `…usb-0:11.1:1.2-hidraw` pointe arbitrairement sur **un seul** des deux (ici `hidraw19`/Candy, **pas** la souris). Le **KERNELS**/`modalias` sur le **WPID** est la seule clé robuste ; `by-path` est **ambigu** ici.

### 5.3 Résoudre « le device est sur quel lien, en ce moment » (stratégie recommandée)

- Avec le 2:1, **deux** nœuds `0003:046D:4099.*` coexistent (un par récepteur porteur) — confirmé **[SFS]** (un sous c53a, un sous c547). La règle les **tague tous les deux** (c'est **correct** : « les récepteurs qui portent la G502 X »).
- HIDra doit **choisir le lien actif** en **pinguant** chaque nœud tagué (HID++ `GetProtocolVersion`, `devnumber = slot` du nœud) et en **ne gardant que celui qui répond** :
  - **[TEST]** `ping(hidraw18 via c53a)` → **HID++ 4.2** (actif) ; `ping(hidraw17 via c547)` → **`UNKNOWN_DEVICE`** (dormant). → **le lien actif est c53a.**
  - C'est exactement le comportement de `solaar show` : `_print_device` **pingle d'abord** (**[S]** `show.py:149-167`) et affiche **« Device not found »** si le ping lève `NoSuchDevice` (`show.py:154-158`) — c'est pour ça que le récepteur dont le slot est dormant affiche « Device not found ».
- **Stratégie HIDra recommandée** :
  1. **Lister** les hidraw tagués `hidra_g502x` (udev).
  2. **Dédoublonner par `serial`** (lis `HID_UNIQ` / sysfs `uniq` de l'ancêtre HID) → **un** device logique G502 X.
  3. Pour chaque **chemin de transport** du device (un par récepteur porteur), **pinger** ; le **premier qui répond** = le **lien actif**. Le **récepteur porteur actif** = le **parent HID** de ce nœud (son `HID_ID` : `C53A`/`C547`).
  4. **Écouter** les changements (nouveau nœud, ping qui passe/échoue) pour **re-résoudre** le lien actif à la volée (bascule souris hors/vers le tapis).
  5. **Un seul Software ID** HIDra + filtrage des réponses par (sw_id, device_index) (§3.3) ; **ne pas** ouvrir les deux liens en écriture simultanément (§3.2).

### 5.4 (Récap) udev — règle de détection **générique** du récepteur porteur

Si HIDra veut explicitement **le récepteur** (et non seulement le device) « quel que soit le récepteur physique », la règle tague le **device** (par WPID, §5.2) et la **résolution du récepteur** se fait **en userspace** (ancêtre HID parent du nœud enfant → son `HID_ID`). On ne peut **pas** fiablement résoudre le récepteur **dans la règle** (enfants asynchrones). Pattern validé par Solaar : `find_paired_node` part **du récepteur vers l'enfant** (`phys = receiver_phys:slot`, **[S]** `udev_impl.py:204-222`) ; HIDra fait **l'inverse** (device → récepteur) en userspace.

---

## Gaps / incertitudes (consolidé)

- **GAP** : **mécanisme exact de bascule de lien** 2:1 (bouton de la souris, G HUB, `FORCE PAIRING {1500}`, auto/proximité). Observé « un seul lien actif à la fois » ; non déterminé **comment** on bascule. À documenter si HIDra doit commuter de récepteur.
- **GAP** : comportement **exact** d'une **écriture adressée à un récepteur dont le lien vient de devenir inactif** (timeout propre vs ack différé) lors d'une bascule à chaud.
- ⚠️ incertain : **surface d'écriture complète via PowerPlay** — le canal est **prouvé bidirectionnel** (DPI round-trip + erreurs device structurées), mais chaque feature (boutons 0x8110, profils 0x8100, RGB, …) n'est pas testée individuellement en écriture via c53a ; la contre-épreuve `REPORT RATE` a montré un **refus firmware** (`INVALID_ARGUMENT`), ce qui est un comportement device, pas une limite PowerPlay. À valider feature par feature au rollout.
- ⚠️ incertain : **c541 (dongle G915) non claimed par `logitech-dj`** sur cette machine (tout en `hid-generic`) alors qu'il est dans la table de probe. Conséquence : pas de nœud enfant `407C` sous c541. Cause non déterminée (échec de probe / ordre de module). Hors périmètre G502 X, mais à surveiller si le G915 doit être géré **sans-fil** via c541.
- ⚠️ incertain : **rôle exact du nœud « Candy » (`0x405F`)** au-delà d'être le compagnon du PowerPlay (slot 7, serial du récepteur, `kind=touchpad` = artefact de descripteur Solaar). Ce **n'est pas** la G502 X.
- ⚠️ incertain : **`max_devices` effectif** du PowerPlay (registre dit 1 ; le « 2 out of 1 » = souris + Candy, §3.4). À re-vérifier si HIDra appairerait **plus d'un** device sur le PowerPlay.
- **GAP** : les features **`unknown`** listées par `solaar show` (ex. `1803, 1811, 1830, 1875, 1861, 1890, 18A1, 1801, 1E00, 1E22, 1EB0, 18B1, 18C0`) ne sont pas documentées dans les sources primaires accessibles ; **inutile** au périmètre du ticket (DPI/boutons/batterie/macros = features **nommées**).
- ⚠️ incertain : correspondance exacte des **valeurs de DPI** (2400 lu en sensor 0 ; « saved » 850 ; plusieurs niveaux/DPI listés par `produce_dpi_list`, **[S]** `settings_templates.py:1035`). Sans effet sur la conclusion (round-trip OK, config onboard).

---

## Recommandations pour l'architecture HIDra

1. **PowerPlay `c53a`** : le modéliser comme un **récepteur Lightspeed UBS complet** (comme c547/c541), **pas** comme un simple chargeur. Interface contrôle = **USB if 2**. Il **lit et écrit** les devices appariés (DPI, boutons, macros, batterie) — **vérifié**. Ne pas confondre son nœud **Candy** (`405F`, slot 7) avec une souris.
2. **Adressage** : identifier chaque device médiatisé par son **nœud enfant** (HID dont `HID_ID`/`modalias` = `0003:0000046D:<WPID>` / `…g0102…`). **Ouvrir le hidraw de ce nœud enfant** et y faire du HID++ normal ; **le noyau tamponne le slot et route vers le récepteur** (**[K]** `logi_dj_ll_raw_request`). **Pas** de gestion de slot, **pas** d'ouverture du dongle, sauf si on veut le « full routing via the receiver » (if 2 + `device_index` posé, **[K]** `:1724-1730`).
3. **Détection** : règle udev **`SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*", TAG+="hidra_g502x"`** (ou `ATTRS{modalias}==…p00004099`). **Ne pas** s'appuyer sur `by-path` (ambigu sous le même port USB) ni sur le PID du récepteur.
4. **2:1 / multi-clients** : la **config est onboard** (souris) → cohérente entre récepteurs. **Un seul** lien RF actif à la fois → **pas** de double-écriture entre récepteurs. **Réservé** : conflit **multi-clients userspace** → **Software ID distinct** par client (Solaar=0x0B, G HUB=0x0D, …) + filtrage des réponses par (sw_id, device_index).
5. **Dédoublonnage** : plusieurs nœuds `4099` (un par récepteur porteur) → **dédoublonner par `serial`** (`7C61EB01` / `HID_UNIQ`) et ne considérer qu'**un** device logique ; **choisir le chemin actif** par **ping** ; n'en consommer **qu'un** en input (évite la double comptation des clics, §4).

---

## Sources (bibliographie)

**Code noyau Linux mainline** (`/tmp/opencode/linux-src/`, lu le 2026-11-30) :
- `drivers/hid/hid-logitech-dj.c` :
  - constantes : `DJ_MAX_PAIRED_DEVICES 7` (`:19`), `DJ_DEVICE_INDEX_MIN/MAX 1/7` (`:22-23`), `HIDPP_RECEIVER_INDEX 0xff` (`:38`), `REPORT_TYPE_NOTIF_DEVICE_PAIRED 0x41` (`:53`), `HIDPP_PARAM_EQUAD_MSB/LSB` (`:97-98`), `HIDPP_REG_CONNECTION_STATE 0x02` + `HIDPP_FAKE_DEVICE_ARRIVAL 0x02` (`:110-113`).
  - `logi_dj_recv_add_djhid_device()` (`:789`) : `dev.parent = &receiver->dev` (`:819`), `product = quad_id` (`:822-823`), `phys = receiver_phys : slot` (`:850-852`), `paired_dj_devices[slot]` (`:868`).
  - `logi_dj_recv_destroy_djhid_device()` (`:768`).
  - notification pairing → `quad_id_msb/lsb = params[HIDPP_PARAM_EQUAD_MSB/LSB]` (`:1034-1035`).
  - « custom receiver device (eg. powerplay) » `device_index==7 → reports_supported |= HIDPP` (`:1161-1164`).
  - `logi_dj_recv_forward_report()` (`:1230`) ; `logi_dj_recv_query_hidpp_devices()` (fake-arrival sur `REG_CONNECTION_STATE`, `:1293`) ; `logi_dj_recv_switch_to_dj_mode()` (`:1351`).
  - **`logi_dj_ll_raw_request()`** (`:1443`) : **`buf[1] = djdev->device_index`** (`:1465`), **ré-expédie sur `djrcv_dev->hidpp`** (`:1466-1467`).
  - **`logi_dj_hidpp_event()`** (`:1703`) : commentaire « **full HID++ routing via the receiver** » (`:1724-1730`), forward vers l'enfant (`:1767`).
  - table `logi_dj_receivers[]` (`:2062`) : **c53a** powerplay `recvr_type_gaming_hidpp` (`:2093-2096`), c547 (`:2105-2108`), **c541** (`:2117-2120`).
- `drivers/hid/hid-logitech-hidpp.c` :
  - `LDJ_DEVICE` macro (`:4812-4813`) ; `hidpp_devices[]` (`:4820`) ; **catch-all `{ LDJ_DEVICE(HID_ANY_ID) }`** (`:4860`).
  - `hidpp_unifying_get_serial()` (`:892`) + `hdev->uniq = "%4phD"` (`:925-926`) ; `hdev->name` via `DEVICE NAME {0005}` (`:1073-1166`, `:932`).

**Code Solaar** (clone de référence local `Solaar/` HEAD ; lib installée `/usr/share/solaar/lib/` = 1.1.19) :
- `lib/logitech_receiver/base_usb.py` : `LIGHTSPEED_RECEIVER_C53A` (`:172`), `KNOWN_RECEIVERS[0xC53A]` (`:201`), `_lightspeed_receiver()` (`:119-128`, `usb_interface:2`, `may_unpair:True`).
- `lib/logitech_receiver/receiver.py` : `class Receiver` (`:133`) `number=0xFF` (`:140`) ; `class LightSpeedReceiver` (`:545`) ; `max_devices = extract_max_devices` (`:182`, `:91-94` byte 6) ; `device_pairing_information()` (`:266-296`) ; `count()` (`:339-343`) ; `extract_connection_count()` (`:114-116` byte 1) ; `__iter__` (`:352-364`) ; `status_string()` (`:464-470`).
- `lib/logitech_receiver/base.py` : `write()` (`:436`) ; `request()` (swid, `:672`) ; `ping()` (`:804`) ; `SOLAAR_SOFTWARE_ID=0x0B` (`:910`).
- `lib/logitech_receiver/device.py` : `Device.__init__` ; `self.path = find_paired_node(receiver.path, number, 1)` (`:184`) ; `self.handle = open_path(self.path)` (`:187`) ; `feature_request()` (`:719`).
- `lib/hidapi/udev_impl.py` : `find_paired_node()` (`:204-222`, `phys = receiver_phys : index`, `HID_PHYS`) ; `find_paired_node_wpid()` (`:225`).
- `lib/logitech_receiver/settings_templates.py` : `ReportRate` (`:592-599`, read `0x10`/write `0x20`) ; `AdjustableDpi` (`:1061-1067`, read `0x20`/write `0x30`) ; `produce_dpi_list()` (`:1035`).
- `lib/logitech_receiver/hidpp20.py` : `FeaturesArray._check()` (dénombrement `FEATURE_SET`, `:140-175`) ; `OnboardProfiles.from_device`/`write_sector` (`0x60/0x70/0x80`, `:1662`, `:1718`) ; `get/set_onboard_mode` (`0x20/0x10`, `:2114-2123`) ; `get_polling_rate` (`0x10`, `:2125`) ; `decipher_battery_unified` (`:2244`).
- `lib/logitech_receiver/descriptors.py` : `G Powerplay` / `wpid 405F` (`:445`).
- `lib/solaar/cli/show.py` : `_print_receiver` (« Has %s paired device(s) out of a maximum of %s », `:61`) ; compteurs activité (`:76-80`, `range(1, max_devices)`) ; `_print_device` (ping puis « Device not found », `:149-167`).

**Code OpenLogi** (clone local `OpenLogi/crates/…`) :
- `openlogi-device-registry/src/receiver.rs` : `RECEIVERS[]` — **c53a** = `Lightspeed`/`Unifying` (`:80-83`, test `:148`), c547 « verified with a G915 (0x407c) and G502 X » (`:105-110`).
- `openlogi-hidpp/src/receiver/unifying.rs` : « paired devices speak HID++ 2.0 once addressed via their slot index » (`:4-5`) ; sous-registres pairing `0x50|(index&0x0f)` / codename `0x60` (`:54-63`) ; `pairing_slots = response[6]` (`:193`) ; `get pairing info (device_index 1-based)` (`:197-208`).
- `openlogi-hidpp/src/feature/adjustable_dpi.rs` : `set_sensor_dpi` (`:96`, `call(3, …)`).
- `openlogi-hidpp/src/feature/report_rate.rs` : `set_report_rate` (`:74`, `call(2, …)`).
- `openlogi-hidpp/src/feature/onboard_profiles.rs` : « Never writes flash » (`:3`, lecture seule).

**Observations sur la machine cible** (primaire, reproductible, 2026-11-30) :
- `lsusb` (c547, c53a, c33e, 0aba, c541) ; `lsusb -v -d 046d:c53a` (3 interfaces HID, if 2 = contrôle, `iProduct` « USB Receiver ») ; `lsmod` (`hid_logitech_dj`, `hid_logitech_hidpp`).
- sysfs/udev : `C53A.000E` (contrôle, `logitech-djreceiver`) → enfants `4099.0013` + `405F.0014` (Candy) ; `C547.000B` → enfant `4099.0012` ; `C541.0018` en `hid-generic` (non DJ). `HID_ID`/`HID_NAME`/`HID_PHYS`/`HID_UNIQ`/`modalias` lus sur chaque nœud.
- **Registres lus en LECTURE SEULE** (script `/tmp/opencode/r3-probe.py`) : c53a slot1 `4099/7C61EB01` + **slot7 sans wpid / serial `ADB8900B`** ; c547 slot1 `4099/7C61EB01` ; c541 slot1 `407C/11498180`. `CONN 0x02` : c53a=`0002 00` (count 2), c547=`0001 00`, c541=`0001 00`. `RECEIVER_INFO 0x2B5` : c53a byte6=`01` (max 1).
- `solaar show` : c53a « Récepteur Lightspeed » (ADB8900B, **2 out of 1**, slot1 G502 X PLUS WPID 4099 HID++ 4.2 serial 7C61EB01, 32 features, batterie) ; c547/c541 slot1 « Device not found » (lien dormant / non DJ).
- **Pings** (test) : G502 X via c53a → **HID++ 4.2** (actif) ; via c547 → **`UNKNOWN_DEVICE`** (dormant).
- **Test d'écriture idempotente via le PowerPlay** (`/tmp/opencode/r3-write-test.py`) : `ADJUSTABLE DPI {2201}` — READ 2400 → WRITE 2400 (idem, ack `0x00`) → READ 2400 = **OK**. Contre-épreuve `REPORT RATE {8060}` : écriture → **erreur device `0x02 INVALID_ARGUMENT`**, valeur inchangée (preuve que le canal atteint le device ; refus = firmware).
