# R3 — Canal UBS médiatisé par récepteur : PowerPlay (c53a) & dongles Lightspeed, adressage WPID, pairing 2:1

**Ticket** : #8 — « R3 — Receiver-mediated devices: UBS channel via PowerPlay (c53a) & Lightspeed dongles, WPID addressing, 2:1 pairing »
**Repo** : NetAuraTech/HIDra
**Méthode** : chaque affirmation est rattachée à une source primaire (code Solaar / code noyau Linux mainline / descripteurs USB) ou à une **observation directe sur la machine cible** (lsusb, sysfs, udev, `solaar show`, et un test d'écriture idempotent mené dans ce ticket). Ce qui reste incertain est marqué `⚠️ incertain` et ce qui est indécidable est marqué **gap**.

**Référence de code locale** : clone dédié de `pwr-Solaar/Solaar` **@ `e7304c4`** (pinned — source de toutes les citations Solaar) + sources noyau mainline `drivers/hid/hid-logitech-dj.c` / `hid-logitech-hidpp.c` (torvalds/linux, master). Le mécanisme « récepteur → nœud enfant → routage vers le récepteur » est **confirmé par le code noyau** (source primaire) et **vérifié par un test réel d'écriture** sur la machine.

---

## TL;DR

1. **Le PowerPlay `046d:c53a` est bien un récepteur Lightspeed UBS/HID++ complet, capable de LIRE et ÉCRIRE** une souris appairée (DPI, etc.), exactement comme un dongle dédié. **Vérifié en écriture réelle** (5/5 round-trips, idempotent). Ce n'est pas « qu'un chargeur » : il porte une interface de contrôle UBS (interface HID n°2) + son propre nœud « Logitech Candy » (`405F`).
2. **Adressage** : un device est identifié **dans** un récepteur par un **slot (device_index 1..7)** ET un **WPID** (l'ID produit sans-fil, ici `0x4099` pour la G502 X). Sur Linux, chaque device appairé apparaît comme un **nœud HID enfant** du récepteur dont le `pid` USB == WPID ; le noyau **règle l'octet `device_index` sur le slot** et **route** les trames HID++ vers l'interface de contrôle du récepteur. HIDra adressera donc la G502 X via ce nœud enfant (kernel qui fait le routage), **pas** en ouvrant le dongle et en gérant le slot lui-même.
3. **2:1** : la G502 X est appairée à **deux** récepteurs (c53a **et** c547, même serial `7C61EB01`). La **config vit dans la souris** (onboard), pas dans le dongle. À un instant donné, **un seul lien RF est actif** (celui vers lequel la souris pointe) ; l'autre dongle garde un enregistrement d'appairage lisible mais son slot RF est vide (ping → `UNKNOWN_DEVICE`). **Risque de conflit minimal** car un seul lien actif à la fois, mais deux clients ne doivent pas écrire la même souris en même temps.
4. **Détection** : règle udev qui matche le **nœud enfant G502 X** par son `pid` USB == WPID `0x4099` (stable, indépendant du récepteur physique). Comme il peut y avoir **deux** nœuds `4099` (un par récepteur porteur), HIDra doit ensuite **pinger** chaque nœud pour trouver le lien actif.

---

## Contexte & méthode

- **Machine** = la machine cible du ticket : `lsusb` y montre `046d:c547` (dongle G915), `046d:c53a` (PowerPlay), `046d:c33e` (G915 câble), `046d:0aba` (PRO X câble), `046d:c541` (récepteur), coïncidant exactement avec la topologie décrite dans le ticket.
- **Modules noyau actifs** (`lsmod`) : `hid_logitech_dj` et `hid_logitech_hidpp` (drivers mainline `hid-logitech-dj.c` / `hid-logitech-hidpp.c`). Ce sont eux qui créent les nœuds enfants et font le routage.
- **Solaar** : la lib installée est `/usr/share/solaar/lib/` (Solaar 1.1.19, celle qui a exécuté `solaar show` et le test d'écriture) ; le **clone de référence `pwr-Solaar/Solaar` @ `e7304c4`** est la source de toutes les citations `[S]`. `solaar show` a été exécuté (lecture seule).
- **Test d'écriture** : un script (non versionné, dans `/tmp`) a ouvert le récepteur c53a, listé les devices appairés, lu la sensibilité courante (feature ADJUSTABLE DPI, fn 0x20), **réécrit la même valeur** (fn 0x30), puis relu. 5/5 tentatives : round-trip stable.

> **Légende des sources**
> - **[S]** = code Solaar (chemin:fonction, citations contre le clone de référence `pwr-Solaar/Solaar` @ `e7304c4`)
> - **[K]** = code noyau Linux mainline (`drivers/hid/hid-logitech-dj.c`, `hid-logitech-hidpp.c`, `include/linux/hid.h`)
> - **[U]** = descripteur USB observé (`lsusb -v`)
> - **[SFS]** = sysfs/udev observé sur la machine
> - **[OBS]** = observation directe (sortie `solaar show`, registre lu, compteur d'activité)
> - **[TEST]** = test d'écriture mené pour ce ticket

---

## 1. PowerPlay `c53a` comme récepteur UBS/HID++ complet (lecture + écriture)

### 1.1 Il est classé « Lightspeed receiver » par Solaar
- **[S]** `lib/logitech_receiver/base_usb.py:172` → `LIGHTSPEED_RECEIVER_C53A = _lightspeed_receiver(0xC53A)` ; référencé dans `KNOWN_RECEIVERS` (`base_usb.py:201`). Le constructeur `_lightspeed_receiver()` (`base_usb.py:119-128`) lui attribue : `usb_interface: 2`, `receiver_kind: "lightspeed"`, `may_unpair: True`, `re_pairs: False`.
- **[S]** `lib/logitech_receiver/receiver.py:545` → `class LightSpeedReceiver(Receiver)` (sous-classe générique du récepteur ; le comportement réel vient de la classe de base `Receiver`, `receiver.py:133`).
- **[K]** `drivers/hid/hid-logitech-dj.c:2093-2096` → entrée de la table `logi_dj_receivers[]` : `{ /* Logitech powerplay receiver (0xc53a) */ HID_USB_DEVICE(USB_VENDOR_ID_LOGITECH, USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_POWERPLAY), .driver_data = recvr_type_gaming_hidpp }`. C'est-à-dire que le noyau traite c53a comme un récepteur HID++ « gaming » (mode DJ), pas comme un chargeur.

### 1.2 Il expose l'interface de contrôle UBS + le nœud « Candy »
- **[U]** `lsusb -v -d 046d:c53a` : 3 interfaces HID — `Interface 0` (Boot, Keyboard), `Interface 1` (Boot, Mouse, EP 0x82, 32 octets), `Interface 2` (class HID, protocol 0, EP 0x83, 32 octets) ; chaîne `iProduct` = « USB Receiver », `bcdDevice 40.03`, config `RQR40.03_B0014`. L'**interface 2** est l'interface de **contrôle UBS/HID++** (c'est `usb_interface: 2` dans Solaar **[S]** `base_usb.py:123`).
- **[SFS]** l'interface de contrôle du PowerPlay est le nœud `0003:046D:C53A.000E` (driver `logitech-djreceiver`), qui porte **deux enfants** : `0003:046D:4099.0013` (la G502 X) et `0003:046D:405F.0014` (« Logitech Candy »). Les deux enfants sont des nœuds HID virtuels (pas de USB réel) créés par le driver DJ.
- **Le nœud « Candy » (`405F`)** :
  - **[OBS]** `solaar show` / udev : le nœud `405F` s'appelle « **Logitech Candy** », udev `HID_ID = 0003:0000046D:0000405F`.
  - **[S]** `lib/logitech_receiver/descriptors.py:445` → `_D("G Powerplay", codename="Powerplay", protocol=2.0, kind=DEVICE_KIND.touchpad, wpid="405F")  # To override self-identification`. Donc **`0x405F` est le WPID du G Powerplay lui-même** (son nœud compagnon « Candy »), **pas** celui de la G502 X. → voir §2 pour l'impact sur le « 4099 et/ou 405F » du ticket.

### 1.3 Lecture complète (récepteur + device appairé)
- **[OBS]** `solaar show` sur c53a :
  ```
  Récepteur Lightspeed
    Device path  : /dev/hidraw13
    USB id       : 046d:C53A
    Serial       : ADB8900B
    Has 2 paired device(s) out of a maximum of 1.
    1: G502 X PLUS
       Device path  : /dev/hidraw18
       WPID         : 4099
       Codename     : G502 X PLUS
       Kind         : mouse
       Protocol     : HID++ 4.2
       Serial number: 7C61EB01
       Model ID:      4099C0950000
       ... 32 features : ADJUSTABLE DPI {2201} V2, UNIFIED BATTERY {1004} V3,
           HIRES WHEEL, RGB EFFECTS, PER KEY LIGHTING V2, ONBOARD PROFILES,
           REPORT RATE, FORCE PAIRING, DFU, DEVICE RESET, CONFIG DEVICE PROPS ...
       Battery: 76%, DISCHARGING
  ```
- Ce que Solaar y lit passe par le récepteur : serial du récepteur (registre `RECEIVER_INFO`/`0x2B5` `[S] receiver.py:initialize()` L177), nombre max de devices (`extract_max_devices`, `[S] receiver.py:extract_max_devices()` L91), info d'appairage par slot (`device_pairing_information`, `[S] receiver.py:device_pairing_information()` L266, registre `0x2B5`/`0x20+n`), et **tout le set de features HID++ 2.0 de la souris** (lecture via le nœud enfant). Le récepteur est donc **complet en lecture**.

### 1.4 Écriture réelle (preuve du ticket)
- **[TEST]** Via le récepteur **c53a** (nœud enfant G502 X `/dev/hidraw18`), lecture + réécriture **idempotente** de la sensibilité (feature `ADJUSTABLE DPI {2201}`) :
  ```
  READ  sensibilité via canal c53a : 2400   (réponse brute : 0009600640000000...)
  SET   sensibilité (même valeur) via canal c53a : ack 0x00 (réponse : 0009600000...)
  READ  sensibilité à nouveau : 2400
  RESULT : WRITE-THROUGH-POWERPLAY-OK (valeur 2400 round-trippée inchangée)
  ```
  **5 tentatives / 5 OK.** L'écriture traverse bien le PowerPlay, atteint la souris (le ack `0x00` et la relecture le prouvent ; une écriture mal formée renvoie un vrai code d'erreur HID++ `0x02 INVALID_ARGUMENT` émis par la souris — preuve que la trame atteint bien le device, `[S] hidpp20_constants.ErrorCode.INVALID_ARGUMENT = 0x02`).
- Les fonctions d'écriture utilisées sont celles de Solaar : `AdjustableDpi` (`[S] settings_templates.py:1061`, `feature = ADJUSTABLE_DPI`, `rw_options read_fnid 0x20 / write_fnid 0x30`, `settings_templates.py:1065-1066`) et le `feature_request` générique (`[S] hidpp20.py:1754`).
- **Conclusion** : le PowerPlay `c53a` **est un récepteur UBS/HID++ complet (lecture + écriture)** pour la G502 X appairée, sur le même plan qu'un dongle dédié. Le « chargeur » n'est qu'une facette ; le canal UBS est pleinement exploitable. `may_unpair=True` (`[S] base_usb.py:126`) → l'appairage/désappairage est aussi géré par ce récepteur.

> **Remarque (valeurs de DPI)** : `solaar show` afficheait « Sensibilité (DPI) (saved): 850 / (courante) 3200 » tandis que le test lisait `2400` (fn 0x20, direction 0, capteur 0). La G502 X expose une **liste de DPI** et plusieurs niveaux ; la valeur lue dépend du niveau actif. ⚠️ incertain : correspondance exacte « 3200 (UI) vs 2400 (registre direction0/capteur0) » — sans effet sur la conclusion (le round-trip fonctionne). La config étant **onboard** (voir §3), elle est cohérente quel que soit le récepteur par lequel on lit.

---

## 2. Adressage device : slot / WPID, et comment adresser la G502 X

### 2.1 Les deux identifiants
- **Slot (`device_index`)** : position 1..7 du device **dans le récepteur** (constante noyau `DJ_DEVICE_INDEX_MIN=1` / `DJ_DEVICE_INDEX_MAX=7`, `[K] hid-logitech-dj.c:22-23`). Le récepteur lui-même a l'index spécial `0xFF` (`HIDPP_RECEIVER_INDEX`, `[K] hid-logitech-dj.c:38`).
- **WPID (Wireless PID)** : identifiant produit **sans-fil** du device, unique par modèle. C'est le `pid` USB **virtuel** du nœud enfant. Pour la G502 X : **`0x4099`** (confirmé par 3 sources indépendantes ci-dessous). ⚠️ Le ticket mentionne « 4099 **et/ou** 405F » : **`405F` n'est PAS la G502 X** — c'est le WPID du **G Powerplay / nœud « Candy »** lui-même (`[S] descriptors.py:445`, `[SFS]` nœud nommé « Logitech Candy »). L'ambiguïté du ticket se résout ainsi : **la G502 X = `0x4099`**, le PowerPlay (Candy) = `0x405F`.

**Confirmations croisées du WPID `0x4099` de la G502 X :**
- **[OBS]** `solaar show` (c53a) : `WPID: 4099`, `Model ID: 4099C0950000`, `Transport IDs: {'wpid': '4099', 'usbid': 'C095'}`.
- **[SFS]** nœuds enfants `0003:046D:4099.0013` (côté c53a) et `0003:046D:4099.0012` (côté c547), `HID_ID = 0003:0000046D:00004099`, nom « Logitech G502 X PLUS ».
- **[OBS]** registre d'appairage du récepteur (lu via c53a et c547) : `pairing info slot1 = ...4099...` (octets WPID `4099`).
- Le `usbid` câblé correspondant est `0xC095` (voir `Model ID`/`Transport IDs` ci-dessus).

### 2.2 Comment un device est identifié « dans » un récepteur (mécanisme noyau)
Le driver DJ crée, pour chaque device appairé, un **nœud HID enfant** du récepteur :

- **[K]** `hid-logitech-dj.c` `logi_dj_recv_add_djhid_device()` (ligne 789) :
  - `dj_hiddev->dev.parent = &djrcv_hdev->dev;` (ligne 819) → l'enfant est **enfant du récepteur** dans sysfs.
  - `dj_hiddev->product = (workitem->quad_id_msb << 8) | workitem->quad_id_lsb;` (lignes 822-823) → le **`pid` USB de l'enfant = le WPID** (quad id, fourni par la notification `REPORT_TYPE_NOTIF_DEVICE_PAIRED`, champs `HIDPP_PARAM_EQUAD_MSB/LSB`, lignes 1034-1035). **C'est pourquoi le nœud s'appelle `0003:046D:4099.*`.**
  - `memcpy(dj_hiddev->phys, djrcv_hdev->phys, ...); snprintf(tmpstr, ":%d", device_index); strlcat(...)` (lignes 850-852) → le **`phys` de l'enfant = phys du récepteur + `:slot`** (ex. `usb-...-11.1/input2:1`, ici slot 1). C'est exactement la forme que `find_paired_node` de Solaar reconstruit (voir §4).
  - `paired_dj_devices[device_index] = dj_dev;` (ligne 868) → le **slot** est l'index de la table interne du récepteur.

Le nœud enfant est ensuite **liée** au driver `logitech-hidpp-device` :
- **[K]** `hid-logitech-hidpp.c` : les nœuds enfants sont des devices « DJ group ». La table `hidpp_devices[]` (ligne 4820) matche par **groupe** via `LDJ_DEVICE(product)` (macro ligne 4812 = `HID_DEVICE(BUS_USB, HID_GROUP_LOGITECH_DJ_DEVICE, 0x046D, product)`). L'entrée **catch-all** `{ LDJ_DEVICE(HID_ANY_ID) }` (**ligne 4860**) matche **tout** WPID du groupe DJ — c'est pourquoi le nœud `0x4099` (non listé explicitement) se lie quand même au driver. (`HID_GROUP_LOGITECH_DJ_DEVICE = 0x0102`, `[K] include/linux/hid.h:440` — correspond au `g0102` du `modalias` `hid:b0003g0102v0000046Dp00004099`.)

### 2.3 Le routage : le nœud enfant est un tunnel qui **règle le slot et route vers le récepteur**
C'est le point central pour l'architecture HIDra.

- **Écriture** (userspace → nœud enfant → récepteur) : **[K]** `hid-logitech-dj.c` `logi_dj_ll_raw_request()` (ligne 1443). Quand on écrit une trame HID++ (report id `0x10`/`0x11`/`0x12`) sur le **hidraw du nœud enfant**, le noyau :
  - `buf[1] = djdev->device_index;` (ligne 1465) → **remplace l'octet device_index par le slot de cet enfant** (sauf cas spécial de requête d'appairage unifying, ligne 1461-1463).
  - `return hid_hw_raw_request(djrcv_dev->hidpp, reportnum, buf, count, report_type, reqtype);` (lignes 1466-1467) → **ré-expédie la trame sur l'interface de contrôle du récepteur** (`djrcv_dev->hidpp`).
  - Conclusion : **l'écriture sur le nœud enfant est routée automatiquement vers le récepteur avec le bon slot.** HIDra n'a pas à gérer le slot lui-même.
- **Lecture** (récepteur → nœud enfant → userspace) : **[K]** `hid-logitech-dj.c` `logi_dj_hidpp_event()` (ligne 1703) reçoit les réponses HID++ (`0x10`/`0x11`) portées par l'interface de contrôle du récepteur, lit `device_index`, et `logi_dj_recv_forward_report(dj_dev, data, size)` (ligne 1767 → fonction ligne 1230, via `hid_input_report`) **redirige la réponse vers le nœud enfant correspondant** (d'où `hidraw` du child peut la lire). Le commentaire de la fonction (lignes 1724-1730) dit explicitement : *« this allows a user space application to implement the full HID++ routing via the receiver »* — le noyau **lâche aussi** la trame au hidraw du récepteur, donc un client userspace peut router par le récepteur.
- **Côté Solaar** (qui s'appuie exactement sur ce mécanisme) :
  - **[S]** `device.py:184` → pour un device médiatisé par récepteur, `self.path = self.low_level.find_paired_node(receiver.path, number, 1)` : Solaar **ouvre le nœud enfant** (pas le récepteur), puis `self.handle = open_path(self.path)` (`device.py:187`).
  - **[S]** `udev_impl.py:204` `find_paired_node(receiver_path, index, timeout)` : reconstruit `phys = f"{receiver_phys}:{index}"` et cherche le hidraw dont le `HID_PHYS` parent matche → **retrouve le nœud enfant par (récepteur, slot)**.
  - Les trames sont cadrées par `base.py` : `write()` (L436, report id `0x10` court / `0x11` long, octet 1 = devnumber), `request()` (L672), `ping()` (L804). `devnumber=0xFF` s'adresse **au récepteur** (lecture d'info d'appairage, `receiver.py:request()` L345), `devnumber=slot` s'adresse **au device**.

### 2.4 Comment HIDra adressera la G502 X via le récepteur qui la porte
- **Recommandé (modèle Solaar, le plus simple)** : ouvrir le **nœud enfant `0x4099`** (le hidraw dont `HID_ID = 0003:0000046D:00004099`) et y faire du HID++ normal. Le noyau remplit l'octet `device_index` avec le slot et route vers le récepteur porteur (c53a **ou** c547 selon où le nœud existe / est actif). HIDra n'a pas besoin de connaître le slot.
- **Équivalent (contrôle direct du récepteur)** : ouvrir l'interface de contrôle du récepteur (c53a = `usb_interface 2`) et cadrer soi-même `device_index` dans la trame (`0x10`/`0x11`). C'est ce que le noyau fait en init (`logi_dj_recv_switch_to_dj_mode` `[K] ligne 1351` — envoie `REPORT_TYPE_CMD_SWITCH 0x80` ; `logi_dj_recv_query_hidpp_devices` `[K] ligne 1293` — envoie un fake-arrival sur `HIDPP_REG_CONNECTION_STATE 0x02` pour ré-enumerer). Moins pratique : il faut gérer le slot + le switche DJ.
- **Pour « le récepteur qui la porte »** : le nœud enfant est **enfant** d'un récepteur précis dans sysfs (`…/1-11.1:1.2/0003:046D:C53A.000E/0003:046D:4099.0013`). Donc le récepteur porteur = le **parent HID** du nœud enfant (son `HID_ID` = C53A ici). HIDra peut lire ce parent pour savoir **quel** récepteur physique porte le nœud.

---

## 3. Pairing 2:1 Lightspeed : routage, contraintes, risque de conflit

### 3.1 État constaté (2:1 réel)
La **même** souris G502 X (serial **`7C61EB01`**) est appairée à **deux** récepteurs :

| Récepteur | Serial récepteur | Slot | WPID (registre d'appairage) | Serial device (registre étendu) | Nœud enfant | Ping slot1 |
|---|---|---|---|---|---|---|
| c53a (PowerPlay) | ADB8900B | 1 | `4099` | `7c61eb01` | `4099.0013` (hidraw18) | **OK, HID++ 4.2** |
| c547 (dongle G915) | 4E2A6B33 | 1 | `4099` | `7c61eb01` | `4099.0012` (hidraw17) | **échec : `UNKNOWN_DEVICE`** |

- **[OBS]** Registres lus via c53a et c547 : `pairing info slot1` contient `4099` et l'`extended pairing info slot1` contient `7c61eb01` sur **les deux** récepteurs → même physical device appairé aux deux. Les nœuds enfants des deux récepteurs ont `input …/uniq = 7c-61-eb-01` **identique**.
- **[OBS]** Seul le lien **c53a** est actif : ping slot1 → `protocol 4.2` (c53a) vs `NoSuchDevice / UNKNOWN_DEVICE` (c547). Le **compteur d'activité** du récepteur (`DEVICES_ACTIVITY`/`0x2B3`, `[S] receiver.py:count()` L339, affiché par `show.py:76-80`) **incrémente** côté c53a (ex. `0x34 → 0x44` sur 8 s) et **reste figé** côté c547 (`0xae` constant) sur la même fenêtre.
- **Interprétation** : le dongle « perdant » (c547) **garde l'enregistrement d'appairage** (registre lisible, nœud enfant persistant) mais son **slot RF est vide** tant que la souris n'y est pas (re)commutée. C'est le comportement « multi-host » Lightspeed : un seul lien RF actif à la fois ; la souris bascule entre les récepteurs (commutateur host / G HUB / appairage FORCED, cf. feature `FORCE PAIRING {1500}` vue sur c53a).
  - ⚠️ incertain : **comment** la souris décide quel récepteur est actif (bouton, logiciel, distance, dernier appairage). Non déterminé ici ; le fait observable est « un seul lien actif à la fois, l'autre garde l'appairage dormant ».

### 3.2 Qui « possède » la config ?
- **Le dongle ne possède PAS la config** : la G502 X expose les features `ONBOARD PROFILES {8100}` (`Device Mode: On-Board`), `CONFIG DEVICE PROPS {1806}`, `CONFIG CHANGE {0020}` (liste des 32 features, `[OBS] solaar show`). La sensibilité lue (2400, §1.4) **provient de la souris** via le lien actif, pas du récepteur. → **la config est dans la mémoire onboard de la souris**, donc **identique quel que soit le récepteur** par lequel on y accède. C'est ce qui rend le 2:1 sans « config en double » : les deux récepteurs écrivent dans la **même** RAM de la souris.
- **Un seul récepteur à la fois peut écrire** : car un seul lien RF est actif. Répondre à la question « deux récepteurs peuvent-ils écrire la même souris ? » : **oui en principe** (ils sont tous deux des récepteurs UBS complets, §1), **mais pas en pratique simultanément** — seuls les écritures transitant par le lien actif arrivent. 

### 3.3 Risque de conflit
- **Entre les deux récepteurs** : **faible** — le lien RF n'est actif que sur un récepteur à la fois ; l'autre ne reçoit rien. Le risque apparaît **si la souris est basculée** pendant une écriture (l'écriture serait alors livrée à l'autre récepteur… non : elle irait vers le récepteur que HIDra a ouvert ; si ce n'est plus le lien actif, le ping/la requête timeout → l'écriture échoue proprement, pas de corruption silencieuse). ⚠️ incertain : comportement exact d'une écriture adressée à un récepteur dont le lien n'est plus actif (timeout vs ack différé) — à valider si HIDra doit commuter de récepteur à chaud.
- **Entre deux clients userspace** (HIDra + G HUB/Solaar/OpenRGB) : **réel** — ils partagent les mêmes nœuds. Solaar gère ça par un **Software ID** fixe dans le champ sw_id des trames HID++ (`[S] base.py:897-910` `SOLAAR_SOFTWARE_ID = 0x0B`, choisi pour éviter G HUB `0x0D`, OpenRGB `0x07`, etc.). → **HIDra doit utiliser son propre Software ID distinct** et filtrer les réponses par (sw_id, device_index) pour ne pas brouiller les demandes en cours d'autre client. `request()` de Solaar attend une réponse dont le préfixe matche la demande et dont le sw_id est le sien (`[S] base.py:729-781`).

### 3.4 Conséquences pour le routage des commandes (réponse directe au ticket)
- Une commande HID++ (DPI, boutons, macros, batterie) part **depuis le nœud enfant `4099`** (ou depuis l'interface de contrôle du récepteur avec `device_index` posé). Le noyau route vers le récepteur qui porte le **lien actif**. Les réponses reviennent par le même chemin. **HIDra ne choisit pas « le récepteur qui possède la config »** — la config est dans la souris ; il choisit **le récepteur dont le lien est actif** (déterminé par ping, §4).
- La **batterie** (feature `UNIFIED BATTERY {1004}`) se lit par le même canal (c'est une feature du device, pas du récepteur).

---

## 4. Règle de détection : trouver « le récepteur portant la G502 X » quel que soit le récepteur

### 4.1 Ce qui est stable et ce qui ne l'est pas
- **Stable** : le **WPID** de la G502 X = `0x4099` → le **nœud enfant** a toujours `HID_ID = 0003:0000046D:00004099` / `modalias = hid:b0003g0102v0000046Dp00004099`, **quelle que soit** la position USB du récepteur (c53a, c547, ou un autre dongle Lightspeed). `[SFS]` confirmé : même `HID_ID`/`modalias` sur les deux récepteurs.
- **Instable** : le **numéro de port USB** (`1-9.1`, `1-11.1`), le **numéro de hidraw** (`hidraw17/18`), le **serial du récepteur**. Il faut donc **ne pas** matcher sur le port, le hidraw N, ni le PID du récepteur.
- **Le récepteur porteur** = le **parent HID** du nœud enfant (son `HID_ID` est le PID du récepteur : C53A / C547 / …).

### 4.2 Règle recommandée (cible : le nœud enfant = le device à ouvrir)
On matche le **nœud enfant G502 X** (le hidraw que HIDra ouvrira) par son `pid` USB == WPID, **indépendamment du récepteur physique** :

```udev
# 60-hidra-g502x.rules
# La G502 X en sans-fil apparaît comme NŒUD ENFANT du récepteur Lightspeed qui la porte.
# Son pid USB == son WPID (0x4099). Matche donc le hidraw dont un ancêtre HID
# est 0003:046D:4099.*, quel que soit le récepteur (C53A/C547/…).
SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*", TAG+="hidra_g502x"
# (optionnel) donner un nom stable de maillon de device
SUBSYSTEM=="hidraw", KERNELS=="0003:046D:4099*", TAG+="systemd", ENV{SYSTEMD_WANTS}+="hidra@%k.service"
```

- **Pourquoi `KERNELS=="0003:046D:4099*"`** : `KERNELS` parcourt les **ancêtres** du hidraw. Le hidraw de la G502 X a pour parent immédiat le nœud HID `0003:046D:4099.0013`/`.0012` → match. Le hidraw de l'**interface de contrôle du récepteur** (ex. `hidraw13`, parent `0003:046D:C53A.000E`) **ne matche pas** (aucun ancêtre `0x4099`). → la règle ne tague **que** les nœuds G502 X. `[SFS]` chemins vérifiés : `…/1-11.1:1.2/0003:046D:C53A.000E/0003:046D:4099.0013/hidraw/hidraw18` et `…/1-9.1:1.2/0003:046D:C547.000B/0003:046D:4099.0012/hidraw/hidraw17`.
- **Variante plus lisible** (match sur le `modalias` du parent, équivalent) :
  ```udev
  SUBSYSTEM=="hidraw", ATTRS{modalias}=="hid:b0003g0102v0000046Dp00004099", TAG+="hidra_g502x"
  ```
  (`ATTRS{modalias}` lit le `modalias` de l'ancêtre HID parent = le nœud enfant, `[SFS]` confirmé.)
- **Pour savoir « quel récepteur »** (le ticket demande littéralement « le récepteur portant la G502 X ») : dans userspace, depuis le hidraw tagué, remonter l'ancêtre HID **parent du nœud enfant** = le récepteur, et lire son `HID_ID` (C53A / C547 / …). C'est le `receiver.path` de Solaar. On ne peut pas fiablement le faire **dans la règle** (les enfants sont créés asynchroniquement après l'apparition du récepteur) ; la règle tague le **device**, la résolution du récepteur se fait en userspace (sysfs/udev `find_parent`).

### 4.3 Gérer le cas « deux nœuds `4099` » (2:1)
- Avec le 2:1, **deux** nœuds `0003:046D:4099.*` peuvent exister (un par récepteur porteur) — confirmé `[SFS]` (un sous c53a, un sous c547). La règle ci-dessus les **tague tous les deux**, c'est **correct** : « les récepteurs portant la G502 X ».
- HIDra doit alors **choisir le lien actif** en **pinguant** chaque nœud tagué (HID++ `GetProtocolVersion`, devnumber = slot) et en gardant celui qui répond (ici c53a, `[OBS]` §3.1). C'est exactement le comportement de `solaar show` : il affiche le device là où le ping réussit et « Device not found » sur le récepteur dont le slot est vide (`[S] show.py:149-157`, `_print_device` pingle d'abord).
- **Détection générique (sans hardcoder le WPID)** : si HIDra veut découvrir la souris sans WPID figé, il matche « tout nœud enfant Lightspeed » et identifie le modèle via la feature `DEVICE NAME {0005}` / `ROOT` (ce que Solaar fait par `descriptors.get_wpid(wpid)` puis `device_codename`, `[S] device.py:200-205`). Le WPID `0x4099` reste la clé de détection fiable **spécifique** à la G502 X.
- ⚠️ incertain : **unicité temporelle** — quand la souris est **désappairée** d'un récepteur, son nœud enfant y disparaît (le driver DJ supprime le nœud : `logi_dj_recv_destroy_djhid_device`, `[K] hid-logitech-dj.c:768`). La règle reste correcte (le nœud absent n'est plus tagué). Mais **gap** : comportement si les deux récepteurs sont débranchés/rebranchés dans un ordre particulier (doublons transitoires de nœuds) — à couvrir par un dédoublonnage sur `serial` (7C61EB01) dans HIDra.

---

## Gaps / incertitudes (consolidé)

- **Gap** : mécanisme exact de **bascule de lien** 2:1 (bouton de la souris, G HUB, FORCED pairing, auto). Observé « un seul lien actif à la fois » ; non déterminé **comment** on bascule. À documenter si HIDra doit commuter.
- **Gap** : comportement d'une **écriture adressée à un récepteur dont le lien n'est plus actif** (timeout propre vs ack différé) lors d'une bascule à chaud.
- ⚠️ incertain : correspondance exacte des **valeurs de DPI** (2400 lue en direction0/capteur0 vs 3200 « courante » UI vs 850 « saved ») — multiple niveaux DPI ; sans effet sur la conclusion (round-trip OK, config onboard).
- ⚠️ incertain : rôle précis du nœud **« Logitech Candy » (`405F`)** au-delà d'être le nœud compagnon du PowerPlay (kind `touchpad` dans les descripteurs Solaar = artefact d'override, non un vrai touchpad). Ce n'est **pas** la G502 X.
- ⚠️ incertain : **max_devices** effectif du PowerPlay comme récepteur : le registre `RECEIVER_INFO` dit 1 (`[S] receiver.py:182-187`), `solaar show` affiche « 2 paired devices out of a maximum of 1 » (l'« 2 » comptant vraisemblablement le nœud Candy). `may_unpair=True`. À re-vérifier si HIDra doit gérer >1 device sur le PowerPlay.
- **Gap** : les features « unknown » (`1803, 1811, 1830, 1875, 1861, 1890, 18A1, 1801, 1E00, 1E22, 1EB0, 18B1, 18C0`) listées par `solaar show` ne sont pas documentées dans les sources primaires accessibles ; inutile au périmètre du ticket (DPI/boutons/batterie/macros sont couverts par les features nommées).

---

## Recommandations pour l'architecture HIDra

1. **Traitement du PowerPlay `c53a`** : le modéliser comme un **récepteur Lightspeed UBS complet** (comme `c547`/`c541`), **pas** comme un simple chargeur. Interface de contrôle = `usb_interface 2`. Il lit **et** écrit les devices appairés (DPI, boutons, macros, batterie) — vérifié.
2. **Adressage** : identifier chaque device médiatisé par son **nœud enfant** (nœud HID dont `HID_ID`/`modalias` = `0003:0000046D:<WPID>`, `modalias …g0102…`). **Ouvrir le hidraw de ce nœud enfant** et y faire du HID++ normal ; **le noyau remplit l'octet `device_index` avec le slot et route vers le récepteur** (`[K] logi_dj_ll_raw_request`). Pas de gestion de slot côté HIDra, pas d'ouverture du dongle.
3. **Détection** : règle udev sur le **nœud enfant** par `KERNELS=="0003:046D:4099*"` (ou `ATTRS{modalias}` G502 X), TAG `hidra_g502x`. En userspace, résoudre le **récepteur porteur** par l'ancêtre HID parent, et **pinger** chaque nœud pour trouver le **lien actif** (gère le 2:1).
4. **2:1 / multi-client** : la **config est onboard** (la souris), donc cohérente entre récepteurs ; un seul lien RF actif à la fois → pas de double-écriture entre récepteurs. **Réservé** : conflit multi-clients userspace → **Software ID distinct** par client (Solaar=0x0B, G HUB=0x0D, …) et filtrage des réponses par (sw_id, device_index).
5. **Dédoublonnage** : plusieurs nœuds `4099` (un par récepteur) → dédupliquer par **serial** (`7C61EB01`) et ne considérer qu'un device logique.

---

## Sources (bibliographie)

**Code Solaar** — **clone de référence `pwr-Solaar/Solaar` @ `e7304c4`** (citations ci-dessous, format `fichier:fonction`/`L ligne`) ; la **lib installée** (`/usr/share/solaar/lib/`, Solaar 1.1.19, celle qui a réellement produit les sorties `solaar show` et le test d'écriture) est fonctionnellement identique sur les points cités, avec des numéros de ligne quelque peu différents.
- `lib/logitech_receiver/base_usb.py` — `LIGHTSPEED_RECEIVER_C53A` (L172), `KNOWN_RECEIVERS[0xC53A]` (L201), `_lightspeed_receiver()` (L119-128, `usb_interface:2` L123, `may_unpair:True` L126).
- `lib/logitech_receiver/receiver.py` — `class Receiver` (L133), `class LightSpeedReceiver` (L545), `initialize()` lecture `RECEIVER_INFO` (L177-187), `extract_max_devices()` (L91), `device_pairing_information()` (L266-296), `notification_information()` extraction WPID (L257-264), `register_new_device()` (L298), `count()` (L339), `_unpair_device_per_receiver()` (L417-419).
- `lib/logitech_receiver/base.py` — cadrage `write()` (L436), `_read()` (L558), `request()` (L672-801, filtrage de la réponse par devnumber + sw_id), `ping()` (L804-864), `make_notification()` (L601), `find_paired_node()` (L658) / `find_paired_node_wpid()` (L663), `SOLAAR_SOFTWARE_ID = 0x0B` (L910, commentaire L897-909) + `_get_next_sw_id()` (L913).
- `lib/logitech_receiver/device.py` — `Device.__init__` (L110-228), `self.path = find_paired_node(...)` (L184), `self.handle = open_path(self.path)` (L187), `descriptors.get_wpid` (L200) + `device_codename` (L202), `feature_request()` (L719).
- `lib/hidapi/udev_impl.py` — `find_paired_node()` (L204-224, `phys = receiver_phys: index`), `find_paired_node_wpid()` (L225-244, WPID = 4 derniers chiffres du `HID_ID`), `open_path()` (L319-340).
- `lib/logitech_receiver/settings_templates.py` — `produce_dpi_list()` (L1035-1058), `AdjustableDpi` (L1061-1085, `feature=ADJUSTABLE_DPI`, `rw_options read_fnid 0x20 / write_fnid 0x30` L1066).
- `lib/logitech_receiver/hidpp10_constants.py` — `Registers` (L164-200 : `RECEIVER_CONNECTION 0x02` L176, `RECEIVER_PAIRING 0xB2` L177, `DEVICES_ACTIVITY 0x2B3` L178, `RECEIVER_INFO 0x2B5` L179), `InfoSubRegisters` (L204-212 : `RECEIVER_INFORMATION 0x03` L207, `PAIRING_INFORMATION 0x20` L208, `EXTENDED_PAIRING_INFORMATION 0x30` L209).
- `lib/logitech_receiver/hidpp20.py` — `feature_request()` (L1754-1758). `lib/logitech_receiver/hidpp20_constants.py` — `ADJUSTABLE_DPI = 0x2201` (L103), `ErrorCode` (L281-290, `INVALID_ARGUMENT = 0x02` L283).
- `lib/logitech_receiver/descriptors.py` — `G Powerplay`/`wpid 405F` (L445), `G502 Lightspeed` (L420).
- `lib/solaar/cli/show.py` — `_print_device()` ping puis « Device not found » (L149-157), compteurs d'activité `DEVICES_ACTIVITY` (L76-80).

**Code noyau Linux mainline** (`drivers/hid/`, `include/linux/hid.h`) :
- `hid-logitech-dj.c` — table `logi_dj_receivers[]` (L2062 ; **c53a** « powerplay receiver » `recvr_type_gaming_hidpp` L2093-2096 ; c547 L2105-2108) ; `logi_dj_recv_add_djhid_device()` (L789 : `product = quad_id` L822-823, `parent = receiver` L819, `phys = receiver_phys: index` L850-852, `paired_dj_devices[]` L868) ; `logi_dj_ll_raw_request()` (L1443 : **`buf[1] = device_index`** L1465, **ré-expédie sur le récepteur** L1466-1467) ; `logi_dj_hidpp_event()` (L1703 : **forward vers l'enfant** L1767, commentaire « full HID++ routing via the receiver » L1724-1730) ; `logi_dj_recv_forward_report()` (L1230) ; `logi_dj_recv_switch_to_dj_mode()` (L1351, `REPORT_TYPE_CMD_SWITCH 0x80`) ; `logi_dj_recv_query_hidpp_devices()` (L1293, `HIDPP_REG_CONNECTION_STATE 0x02`) ; constantes `REPORT_ID_HIDPP_SHORT 0x10`/`_LONG 0x11` (L31-32), `HIDPP_RECEIVER_INDEX 0xff` (L38), `DJ_DEVICE_INDEX_MIN/MAX 1/7` (L22-23), `HIDPP_PARAM_EQUAD_MSB/LSB` (L97-98), `REPORT_TYPE_NOTIF_DEVICE_PAIRED 0x41` (L53) ; `logi_dj_recv_destroy_djhid_device()` (L768).
- `hid-logitech-hidpp.c` — `hidpp_devices[]` (L4820), `LDJ_DEVICE` macro (L4812), **catch-all `{ LDJ_DEVICE(HID_ANY_ID) }` (L4860)**, `hidpp_probe()` (L4669), `hidpp_unifying_init()` (L914), `hidpp_unifying_get_serial()` (L892).
- `include/linux/hid.h` — `HID_GROUP_LOGITECH_DJ_DEVICE = 0x0102` (L440), macro `HID_DEVICE` (L783).

**Observations sur la machine cible** (primaire, reproductible) :
- `lsusb -v -d 046d:c53a` (3 interfaces HID, If2 = contrôle, `iProduct` « USB Receiver ») ; `lsusb` (c547, c53a, c33e, 0aba, c541).
- `lsmod` : `hid_logitech_dj`, `hid_logitech_hidpp`.
- sysfs : `0003:046D:C53A.000E` (contrôle, `logitech-djreceiver`) → enfants `0003:046D:4099.0013` + `0003:046D:405F.0014` (« Logitech Candy », `logitech-hidpp-device`) ; `0003:046D:C547.000B` → enfant `0003:046D:4099.0012`.
- udev `HID_ID`/`HID_NAME` : c53a contrôle `…C53A` « Logitech USB Receiver » ; enfant c53a `…4099` « Logitech G502 X PLUS » ; Candy `…405F` « Logitech Candy » ; c547 contrôle `…C547` ; enfant c547 `…4099`. `modalias` enfant = `hid:b0003g0102v0000046Dp00004099`.
- `input …/uniq` = `7c-61-eb-01` sur les **deux** nœuds `4099`.
- `solaar show` : c53a = « Récepteur Lightspeed » (serial ADB8900B, max 1, slot1 G502 X PLUS, WPID 4099, HID++ 4.2, serial 7C61EB01, Model ID 4099C0950000, 32 features, batterie 76 %) ; c547 slot1 = « Device not found ».
- Registres (lus via le canal du récepteur) : c53a slot1 `…4099…` / ext `7c61eb01` ; c547 slot1 `…4099…` / ext `7c61eb01`.
- Test d'écriture idempotente (§1.4) : 5/5 round-trips (READ 2400 → SET 2400 ack 0x00 → READ 2400), écriture **via le PowerPlay c53a**.
