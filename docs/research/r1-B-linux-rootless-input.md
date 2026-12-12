# R1 — Volet B : stack Linux rootless (accès devices, capture/réinjection, focus, autostart)

> Recherche « R1 — Core: Logitech UBS protocol, rootless Linux access, and Rust/Tauri foundation »,
> carte wayfinder HIDra (repo `NetAuraTech/HIDra`). Volet B uniquement : accès rootless aux
> devices (`/dev/hidraw`, `/dev/uinput`, `/dev/input/event*`), capture exclusive clavier +
> réinjection uinput, détection du focus de fenêtre sous Wayland, autostart + core headless
> (systemd user service, activation D-Bus, lancement UI Tauri à la demande).
>
> Date : 2026-11-30. Machine cible : **Ubuntu 26.04.1 LTS « Resolute Raccoon »**, kernel
> **7.0.0-44-generic**, udev/systemd **259.9-0ubuntu0.1**, session **Wayland** GNOME 50.1
> (Mutter), PipeWire actif, **AppArmor enabled** (`aa=Y`), **lockdown `[none]`**.
> Méthode : sources primaires (sources kernel **v7.0** = tag `v7.0` de `torvalds/linux`,
> sources udev/systemd **v259** = tarball `systemd-259`, XML des protocoles Wayland, spec
> D-Bus) **et** vérifications empiriques sur la machine cible (`stat`/`getfacl`, `open()`
> rootless, `udevadm info`, `dpkg -S`, énumération AT-SPI, sondes X11/XWayland,
> `systemctl --user show-environment`). Chaque affirmation est citée.
> `⚠️` = incertain ou contradictoire. **GAP** = indécidable avec les sources disponibles.

**Synthèse des verrous (à re-vérifier au démarrage du développement) :**

| Ressource | État constaté sur la machine | Accès rootless | Origine (vérifiée `dpkg -S` / `udevadm info`) |
|---|---|---|---|
| `/dev/hidraw*` (**23** nœuds) | `root:plugdev 0660` + ACL `user:aymeric:rw-` | **OK** (testé : `open(O_RDWR)` réussi) | règle **locale** `/etc/udev/rules.d/72-signalrgb.rules` (`KERNEL=="hidraw*", TAG+="uaccess", GROUP="plugdev", MODE="0660"`) + tag `uaccess` → ACL logind |
| `/dev/input/event*` (**20** nœuds) | USB-Logitech : `root:plugdev 0660` + ACL ; int/PS2 : `root:input 0660` | **OK pour l'USB-Logitech, KO pour l'int** (testé : `event0` → EACCES, `event4` → OK) | USB-Logitech : règle locale `72-signalrgb.rules` (`SUBSYSTEMS=="usb", ATTRS{idVendor}=="046d"` couvre l'event node) ; int : défaut stock `50-udev-default.rules` `GROUP="input"` (groupe vide) |
| `/dev/uinput` | `root:root 0600` (+ ACL `user:aymeric:rw-` ; le « `rw` groupe » de `stat` est le **mask** ACL) | **OK** (testé : `open(O_RDWR|O_NONBLOCK)` réussi) | nœud présent car **uinput est compilé dans le kernel** (`CONFIG_INPUT_UINPUT=y`, `modinfo uinput` → `builtin`) ; l'ACL vient des règles **packagées** `/lib/udev/rules.d/60-solaar.rules` (paquet `solaar`) **et** `60-steam-input.rules` (paquet `steam-launcher`) : `TAG+="uaccess"` + `static_node=uinput` |
| kernel | `CONFIG_INPUT_EVDEV=y`, `CONFIG_INPUT_UINPUT=y`, `CONFIG_HIDRAW=y` | — | `/boot/config-7.0.0-44-generic` |
| modules | `uinput` **non-mODULE** (builtin, toujours présent) ; `usbhid`, `hid`, `hid_logitech_dj`, `hid_logitech_hidpp` chargés | — | `modinfo uinput`, `/boot/config-7.0.0-44-generic` |

→ **Le rootless est déjà debout sur cette machine, mais il repose sur des règles locales
(`72-signalrgb.rules`) et des règles packagées par d'autres projets (`solaar`,
`steam-launcher`).** HIDra devra livrer **sa propre règle** proprement nommée et idempotente,
et ne pas dépendre des règles d'autrui (voir §1.6). **Note** : le fichier
`/etc/udev/rules.d/70-openlogi.rules` **n'est PAS installé** sur cette machine — la règle
OpenLogi (`OpenLogi/packaging/linux/udev/70-openlogi.rules`) sert de **référence**
(dans le repo), pas de source des ACL actuels.

---

## 1. Accès rootless à `/dev/hidraw` + `/dev/uinput`

### 1.1 Rôle des groupes

- **`plugdev`** : sur Debian/Ubuntu, c'est un groupe conventionnel « périphériques USB
  branchés » (historique) — il **n'a aucun lien avec le type de device**. Il **n'est pas** un
  groupe « hidraw » universel. Vérification locale : `/etc/group` → `plugdev:x:46:aymeric` ;
  les nœuds `/dev/hidraw*` de cette machine portent `root:plugdev` **uniquement** à cause de
  la règle locale `/etc/udev/rules.d/72-signalrgb.rules` :
  ```
  KERNEL=="hidraw*", TAG+="uaccess", GROUP="plugdev", MODE="0660"
  ```
  (fichier installé manuellement par SignalRGB — en-tête : « These rules grant access to HID,
  I2C, serial and RAPL devices for RGB lighting control » ; **`dpkg -S` → aucun paquet**
  `signalrgb` ne correspond, installation par script). C'est cette règle qui explique les
  `root:plugdev` observés sur **tous** les hidraw — y compris le contrôleur LED (`hidraw0`)
  qui n'a rien à voir avec Logitech. La même règle tag aussi les event nodes USB-Logitech
  via `SUBSYSTEMS=="usb", ATTRS{idVendor}=="046d", …` (`SUBSYSTEMS` = le subsystem d'un
  **parent** : un event node `SUBSYSTEM=="input"` dont le parent USB est `046d` match).
- **`input`** : le groupe que la règle udev **stock** d'Ubuntu applique aux nœuds evdev.
  `/lib/udev/rules.d/50-udev-default.rules:51` : `SUBSYSTEM=="input", GROUP="input"`.
  C'est le groupe « natif » des `/dev/input/event*`. Sur cette machine le groupe `input`
  existe mais est **vide** (`input:x:994:`) → l'utilisateur `aymeric` n'y appartient pas →
  les event nodes des devices « non-USB » (PS2/int, ex. `event0` = clavier intégré/son)
  sont **inaccessibles** en rootless (testé : `open(/dev/input/event0, O_RDONLY)` →
  `EACCES`). Les event nodes USB de Logitech sont accessibles **non** à cause de `plugdev`
  par le groupe, mais à cause de l'**ACL uaccess** posée par logind (voir §1.2) ; le groupe
  `plugdev` qu'ils affichent provient de la règle locale `72-signalrgb.rules`.
- **`uinput`** : il **n'existe pas** de groupe `uinput` sur Ubuntu (ni dans `/etc/group`,
  ni de règle stock qui crée un groupe `uinput`). Les tutos qui recommandent
  `KERNEL=="uinput", GROUP="uinput"` sont des conventions **Debian/Arch communautaires**,
  pas un mécanisme distro. ⚠️ Le groupe `uinput` n'est référencé dans aucun fichier
  `/lib/udev/*` de cette machine. Conclusion : le groupe `uinput` est un **anti-pattern sur
  Ubuntu** — le mécanisme propre est soit le tag `uaccess` (ACL logind, « user du seat »),
  soit une règle `MODE`/`GROUP` explicite.

### 1.2 Le mécanisme `uaccess` (le cœur du rootless sous systemd-logind)

C'est le mécanisme qui met les `+` (ACL) sur les nœuds de cette machine. Chaîne complète,
toute vérifiée en source (systemd v259, tarball `systemd-259` ; fichiers udev stock de la
machine) :

1. Une règle udev (stock, packagée ou locale) pose `TAG+="uaccess"` sur un device.
   Exemples sur **cette** machine :
   - `/lib/udev/rules.d/60-solaar.rules:6` (paquet **`solaar`** 1.1.19-1) :
     `KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"` ;
     la même règle tag aussi les hidraw Logitech (`ATTRS{idVendor}=="046d"`,
     `KERNELS=="0005:046D:*"`, Lenovo `17ef:6042`).
   - `/lib/udev/rules.d/60-steam-input.rules:5` (paquet **`steam-launcher`**) : même règle
     uinput ;
   - `/lib/udev/rules.d/70-uaccess.rules` (paquet `systemd`) : ne tag **que** les
     joystick/AV/wallet/3D-mouse (`SUBSYSTEM=="input", ENV{ID_INPUT_JOYSTICK}=="?*",
     TAG+="uaccess"` ligne 69, plus `ID_AV_*`, `ID_HARDWARE_WALLET`, `ID_INPUT_3D_MOUSE`)
     — **pas** les clavier/souris/hidraw génériques.
   - `/etc/udev/rules.d/72-signalrgb.rules` (locale) : `KERNEL=="hidraw*"` +
     `SUBSYSTEMS=="usb", ATTRS{idVendor}=="<vid>"` (y compris `046d` Logitech).
2. `/lib/udev/rules.d/71-seat.rules` (paquet `systemd`) :
   `SUBSYSTEM=="hidraw", KERNEL=="hidraw*", TAG+="seat"` **et**
   `SUBSYSTEM=="input", KERNEL=="input*", TAG+="seat"` → chaque nœud est rattaché à un
   **seat** (ici `seat0`). ⚠️ **Mais** : un event node BT-direct qui « hangs off
   `/devices/virtual/misc/uhid` » **n'a pas de parent USB/PCI identifiable** → `71-seat` ne
   pose pas de seat fiable et `sd_seat_get_active` ne le voit pas (point documenté dans la
   règle OpenLogi `packaging/linux/udev/70-openlogi.rules` : « a Bluetooth mouse hangs off
   /devices/virtual/misc/uhid, which belongs to no seat »).
3. `/lib/udev/rules.d/73-seat-late.rules:16` (paquet `systemd`) :
   `TAG=="uaccess|xaccess-*", ENV{MAJOR}!="", RUN{builtin}+="uaccess"` → lance le **builtin
   uaccess** de udev au moment de l'événement (et à chaque hotplug).
4. Le builtin (`src/udev/udev-builtin-uaccess.c`, systemd **v259** — à la racine de
   `src/udev/`, **pas** `src/udev/builtin/`, GPL-2.0+) :
   - ignore le mode test (`EVENT_UDEV_WORKER` requis, ligne 16) ;
   - **si logind ne tourne pas : retour sans rien faire** (pas d'ACL, ligne 24) ;
   - lit le **seat** du device, puis `sd_seat_get_active(seat, NULL, &uid)` (ligne 42) →
     **l'UID de la session active sur ce seat** ;
   - pose l'ACL POSIX `user:<uid>:rw` sur le nœud (`devnode_acl(fd, uid)`, ligne 53), et en
     **retire une / la reset pour `uid=0`** s'il n'y a pas de session active (lignes 61-63,
     « reset ACL ») ;
   - `umask(0022)` (ligne 21).
   → C'est exactement ce qu'on observe : `getfacl /dev/uinput` → `user:aymeric:rw- /
   mask::rw-`, et `getfacl /dev/hidraw0` → `user:aymeric:rw- / group::rw-`. Les `stat`
   affichent alors `crw-rw----+` : le `+` = présence d'ACL ; le `rw` du « groupe » dans la
   vue stat est le **mask de l'ACL**, pas un droit groupe effectif (le groupe `root` reste
   `---` dans l'ACL : `group::---`).

**Conséquences opérationnelles (pièges majeurs) :**

- **L'ACL est posée par udev au hotplug, pas par logind au login** : `sd_seat_get_active`
  est appelé **par le builtin uaccess** (source ci-dessus), qui tourne dans le contexte du
  worker udev. En pratique : au boot, avant la session active, l'ACL est **reset** ; dès que
  la session devient active (et à chaque **réinsertion** du device), l'ACL est posée. Donc :
  - un device branché **avant** la connexion graphique obtient son ACL à l'activation de la
    session **uniquement s'il est re-triggeré** ; la pratique sûre (celle d'OpenLogi/Solaar)
    est `sudo udevadm control --reload-rules && sudo udevadm trigger` après install des
    règles, puis **déconnexion/connexion** (déclaré par les deux : OpenLogi
    `docs/INSTALL-linux.md` et Solaar `docs/installation.md` « Log out and log back in »).
  - **piège multi-seat / écran de veille** : `sd_seat_get_active` renvoie l'UID de la
    session *active* ; si un autre utilisateur prend le seat, l'ACL suivante posée (à un
    hotplug) ciblera l'autre UID. Pour un usage single-user, sans impact.
- **Le `+` dans `stat` peut tromper** : il signifie « il y a une ACL étendue », pas
  « je peux écrire ». Vérifier avec `getfacl -p <nœud>` et un `open()` réel.
- **Les nœuds sans session active n'ont PAS d'ACL** (reset `uid=0`). Donc **headless
  (SSH sans session graphique, TTY console) = pas d'ACL uaccess** → le daemon user qui
  tourne via linger (voir §4) doit compter sur le **groupe** (`plugdev`/`input`) ou une
  `MODE` explicite, pas sur l'ACL. C'est le piège le plus important du volet 4.

### 1.3 Pièges spécifiques Ubuntu 26.04 (résumé)

1. **`plugdev` ≠ « permissions USB »** : c'est un groupe conventionnel utilisé par les règles
   locales de cette machine (`72-signalrgb.rules`) pour tagger **tous** les hidraw en
   `root:plugdev 0660`. Sur une installation propre d'Ubuntu 26.04 (sans cette règle), les
   hidraw n'ont **aucun groupe stock** assigné : la règle
   `/lib/udev/rules.d/50-udev-default.rules` ne contient pour `hidraw` qu'une ligne
   `SUBSYSTEM=="hidraw", IMPORT{builtin}="hwdb"` (ligne 18) et **aucun** `GROUP`/`MODE` pour
   `hidraw` ni pour `uinput` (vérifié : seul le groupe `input` est assigné, aux event nodes,
   ligne 51). Le mode « propre » avant udev est le mode **devtmpfs par défaut 0600** (source
   kernel v7.0, `drivers/base/devtmpfs.c` : commentaire de tête « owned by root and have a
   default mode of 0600. Subsystems can overwrite the default setting if needed » +
   `req.mode = 0600` **ligne 144**) ; les drivers `hidraw`/`uinput` n'overridant pas le mode
   (voir §1.5). → **Sur Ubuntu propre, `hidraw` = `root:root 0600` et `uinput` =
   `root:root 0600` : aucun accès rootless sans règle.** C'est l'« état d'usine » auquel il
   faut penser pour le packaging, pas l'état de cette machine.
2. **Le groupe `input` vide est le piège des event nodes** : `50-udev-default.rules` met
   `GROUP="input"` sur `SUBSYSTEM=="input"` ; si l'utilisateur n'est pas dans `input`, les
   `event*` des devices non tagués `uaccess` (PS2, et **Bluetooth BT-direct** qui « hangs off
   `/devices/virtual/misc/uhid` » et n'appartient à aucun seat — point documenté dans la
   règle OpenLogi) sont injoignables. Testé : `event0` (root:input) → `EACCES`.
3. **Le groupe `uinput` n'existe pas sur Ubuntu** (cf. §1.1) — ne pas l'utiliser.
4. **uinput est un *builtin*, pas un module** : `modinfo uinput` → `filename: (builtin)`,
   `/boot/config-7.0.0-44-generic` → `CONFIG_INPUT_UINPUT=y`. Le nœud `/dev/uinput` existe
   donc **toujours** au boot (créé par devtmpfs à l'enregistrement du device `misc`), sans
   `modprobe`. La règle `OPTIONS+="static_node=uinput"` (Solaar/Steam/OpenLogi) n'est alors
   **plus** nécessaire à l'existence du nœud — elle ne sert plus qu'à poser le tag `uaccess`
   (l'ACL). ⚠️ Sur un kernel où `CONFIG_INPUT_UINPUT=m`, le raisonnement change (nœud créé à
   l'auto-charge ; `static_node` devient porteur). Hors périmètre cible (ici `=y`).
5. **uinput dans un conteneur/sandbox** : le nœud `/dev/uinput` n'existe pas dans un
   conteneur Docker/LXC par défaut (pas de devtmpfs monté en rw exposant le device). Le
   `open()` échoue `ENOENT` ; il faut soit `--device /dev/uinput` (Docker) soit
   `--privileged`. ⚠️ incertain : non testé sur cette machine ; le seccomp Docker par défaut
   autorise `ioctl` (syscall générique) — le verrou serait le **device node absent**, pas le
   seccomp.
6. **AppArmor** : `aa=Y` (module actif). Sur Ubuntu, **pas de profil AppArmor spécifique à
   `/dev/uinput` ou `/dev/hidraw*` pour les binaires vanilla** (les profils snapd
   auto-générés ne concernent que les snaps). ⚠️ incertain : `aa-status` non lisible en
   non-root (« You do not have enough privilege ») ; à re-vérifier avec `sudo aa-status`.
   Pour un binaire vanilla (non-snap, non-flatpak) lancé par l'utilisateur, AppArmor ne
   bloque pas l'accès aux nodes : le contrôle est **udev + ACL POSIX uniquement**. Un
   **snap** de HIDra serait en revanche confiné.
7. **lockdown** : `[none]` → pas de verrou kernel sur `uinput`/`kexec`/`bpf` (source :
   `/sys/kernel/security/lockdown`). Hors périmètre cible (machine en `none`).
8. **L'ordre de tri des règles udev est porteur** : la règle locale
   `72-signalrgb.rules` documente explicitement (commentaire dans le fichier) : « The 72-
   prefix is load-bearing. systemd applies the uaccess ACL from 73-seat-late.rules, so a tag
   set by a file sorting after that one is never seen and the tag silently does nothing.
   Staying below 73 keeps uaccess live ». → **HIDra doit nommer sa règle `70-…` ou moins**
   pour que le tag `uaccess` soit vu par `73-seat-late.rules` (ligne 16). (Les
   `60-steam-*.rules` et `60-solaar.rules` sont dans le même registre.)
9. **`OPTIONS+="static_node=uinput"`** : ici (uinput **builtin**) le nœud existe déjà au
   boot, donc `static_node` est redondant pour l'existence du nœud — mais la ligne porte le
   `TAG+="uaccess"` qui déclenche l'ACL. Solaar/Steam/OpenLogi l'utilisent tous les deux
   (statut quo ; ne pas le supprimer pour ne pas casser l'ACL).

### 1.4 Règles udev concrètes et testables pour HIDra (livrable)

**Règle recommandée — `/etc/udev/rules.d/70-hidra.rules`** (livrée par le paquet ; `70-`
pour trier avant `73-seat-late.rules`, §1.3.8) :

```udev
# HIDra — accès rootless aux devices Logitech (VID 046d) et au réinjecteur uinput.
# Mécanisme : TAG+="uaccess" → l'ACL POSIX user:<uid-session-active>:rw est posée par
# le builtin uaccess de udev (sd_seat_get_active) à chaque hotplug. Voir la doc de
# systemd-logind(8) / le builtin uaccess de systemd v259.
# Nommée 70- pour trier AVANT 73-seat-late.rules (sinon le tag n'est jamais vu).

# ── uinput : le réinjecteur (device virtuel clavier/souris) ──────────────
# TAG uaccess pour l'ACL. (static_node=uinput : redondant ici car uinput est
# builtin, conservé pour compatibilité avec les kernels où UINPUT=m.)
KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"

# ── hidraw : récepteurs / devices Logitech (protocole UBS/HID++) ─────────
# USB (Unifying/Bolt/wired) : ATTRS{idVendor} remonte la chaîne USB sysfs.
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="046d", TAG+="uaccess"
# Bluetooth (bus virtuel uhid) : pas de ATTRS{idVendor} ; matcher le nom HID
# "bus:VID:PID.iface" où le VID est MAJUSCULE.
SUBSYSTEM=="hidraw", KERNELS=="*:046D:*", TAG+="uaccess"

# ── event nodes (evdev) des pointeurs Logitech — SEULEMENT si HIDra fait
#    de la capture exclusive clavier/souris (§2). ⚠️ Sensible : c'est l'accès
#    au flux clavier/souris. Ne le poser que si le capture/replay est réellement
#    utilisé ; l'appliquer au niveau de l'UID, pas au monde.
#    (Pattern repris de la règle OpenLogi, qui se limite volontairement aux
#    pointeurs : « a Logitech keyboard's keystrokes must never become readable
#    session-wide ».)
SUBSYSTEM=="input", KERNEL=="event*", ENV{ID_INPUT_MOUSE}=="1", ATTRS{idVendor}=="046d", TAG+="uaccess"
SUBSYSTEM=="input", KERNEL=="event*", ENV{ID_INPUT_MOUSE}=="1", KERNELS=="*:046D:*", TAG+="uaccess"
```

**Vérifier l'effet (sans reboot) :**
```sh
sudo udevadm control --reload-rules
sudo udevadm trigger              # re-apply aux devices déjà présents
# puis reconnecter le récepteur (ou udevadm trigger sur son syspath) pour
# ré-appliquer l'ACL à la session active courante :
getfacl -p /dev/uinput /dev/hidraw*    # attendre user:<moi>:rw-
python3 -c "import os; os.open('/dev/uinput', os.O_RDWR|os.O_NONBLOCK); print('uinput OK')"
python3 -c "import os; os.open('/dev/hidraw0', os.O_RDWR); print('hidraw OK')"
```
Sur cette machine, le test « avant » est déjà positif (les règles SignalRGB/Solaar/Steam
sont déjà installées) — le test déterminant est sur une **installation propre** (sans
`72-signalrgb.rules`, sans paquet `solaar`), où seuls `70-hidra.rules` existent.

**Fallback non-systemd (ou si on veut un accès par groupe, ex. SSH headless)** : remplacer
`TAG+="uaccess"` par une assignation explicite et créer le groupe :
```udev
KERNEL=="uinput", SUBSYSTEM=="misc", GROUP="hidra", MODE="0660", OPTIONS+="static_node=uinput"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="046d", GROUP="hidra", MODE="0660"
```
puis `sudo groupadd -f hidra && sudo usermod -aG hidra $USER` (re-login requis). C'est le
chemin « SysV init / OpenRC » documenté par OpenLogi (`70-openlogi.rules`, commentaire de
tête) et le seul qui fonctionne **headless sans session active** (l'ACL uaccess exige une
session active, §1.2). ⚠️ Pour le cas headless du volet 4, c'est le chemin groupe qui est
le plus sûr, parce que `sd_seat_get_active` renvoie une erreur sans session active et le
builtin **reset** l'ACL (lignes 61-63).

**Piège de la règle `MODE` vs groupe stock** : si on pose `GROUP="input"` sur les event
nodes **et** que l'utilisateur n'est pas dans `input`, la règle n'aide pas. Préférer un
groupe dédié (`hidra`) qu'on contrôle, ou l'ACL `uaccess`. Ne **pas** faire `MODE="0666"`
sur les event nodes clavier (n'importe quel process du user pourrait lire le clavier —
c'est exactement ce que la règle OpenLogi évite en limitant aux **pointeurs**
`ID_INPUT_MOUSE`).

### 1.5 Pourquoi « propre » = `0600 root:root` (baseline kernel)

- **devtmpfs** : « owned by root and have a default mode of 0600. Subsystems can overwrite
  the default setting if needed » — kernel **v7.0**, `drivers/base/devtmpfs.c` (commentaire
  de tête, lignes 6-15 ; `req.mode = 0600` **ligne 144**) si le driver ne fournit pas de
  mode.
- **`hidraw`** : créé via `device_create(&hidraw_class, …)` (kernel v7.0,
  `drivers/hid/hidraw.c:628`) ; la classe `hidraw_class` (`hidraw.c:35`) ne définit pas de
  `.devnode` qui override le mode → hérite du 0600.
- **`uinput`** : `module_misc_device(uinput_misc)` (kernel v7.0,
  `drivers/input/misc/uinput.c:1164`) → passe par `misc_register` → classe `misc` dont le
  `devnode` (`misc_devnode`, `drivers/char/misc.c:169`) ne pose un mode que si `c->mode` est
  set — et `uinput_misc` ne le set **pas** (`uinput.c:1159` : `static struct miscdevice
  uinput_misc = { .fops, .minor=UINPUT_MINOR, .name=UINPUT_NAME }`, sans `.mode`) → 0600.
- **udev** ensuite n'override que ce que les règles disent. La règle stock
  `50-udev-default.rules` : `SUBSYSTEM=="input", GROUP="input"` (event nodes →
  `root:input 0660` en pratique, car udev « upgrade » le mode à 0660 quand un groupe est
  posé sans mode — `src/udev/udev-node.c` v259, lignes 657-659 : « If group is set, but
  mode is not set, "upgrade" mode for the group » → `mode = 0660`). **Aucune** règle stock
  ne touche `hidraw` (autre que `IMPORT{builtin}="hwdb"`, qui importe des propriétés, pas
  des permissions) ni `uinput` (hors `60-solaar.rules` / `60-steam-input.rules`, qui sont
  des paquets **tiers** — Solaar, steam-launcher — installés par l'utilisateur, pas du base
  Ubuntu).

→ Sur une install propre : `hidraw*` = `root:root 0600`, `uinput` = `root:root 0600`,
`event*` = `root:input 0660`. **Aucun accès rootless sans règle.** C'est la baseline à
tester dans le packaging.

### 1.6 Recommandation de packaging

- Livrer `70-hidra.rules` (nommé `70-` pour trier avant `73-seat-late.rules`) via le paquet,
  **idempotent** (surcharge propre, pas d'append).
- Ne **pas** dépendre des règles SignalRGB/Solaar/Steam (elles sont locales/packagées et
  remplaçables) ; mais ne pas les supprimer non plus (elles sont orthogonales et déjà
  fonctionnelles).
- Offrir les deux mécanismes : `uaccess` (défaut, propre, per-user-seat) + fallback groupe
  `hidra` (headless/SSH). Documenter que le headless pur (sans session active) **nécessite**
  le groupe, l'ACL étant reset sans session active (§1.2, builtin uaccess).
- `udevadm control --reload-rules && udevadm trigger` dans le postinst du paquet (pattern
  Solaar/OpenLogi, vérifié dans leurs docs).

---

## 2. Capture exclusive clavier + réinjection (evdev grab → uinput)

### 2.1 Mécanisme du grab exclusif (source kernel v7.0, numéros de ligne vérifiés)

- **`EVIOCGRAB`** (ioctl, `include/uapi/linux/input.h` v7.0 **ligne 186** :
  `#define EVIOCGRAB _IOW('E', 0x90, int) /* Grab/Release device */`) :
  - **`ioctl(fd, EVIOCGRAB, 1)`** → `evdev_grab()` (`drivers/input/evdev.c:332`) :
    renvoie `-EBUSY` **ligne 337** si `evdev->grab` est déjà set (un autre client grab),
    sinon `input_grab_device()` (`evdev.c:339` → `drivers/input/input.c:520`) pose
    `dev->grab = handle` sous RCU (lignes 525-528). → **le 2ᵉ grab simultané échoue
    `EBUSY`** ; le grab est **par client (fd)**, pas par process (un process peut grab
    plusieurs devices, mais un device ne peut avoir qu'un seul grabber).
  - **Effet** (`input.c`, `input_pass_values` **lignes 111-128** : `handle =
    rcu_dereference(dev->grab); if (handle) { count = handle->handle_events(...); break; }`)
    : tant que `dev->grab` est set, **seul le handle grabber** reçoit les événements ; les
    autres clients evdev (libinput → Wayland/X) **ne reçoivent rien**. Les événements
    injectés par d'autres handles sont ignorés tant que le device est grabbed (commentaire
    `input.c:512-519` : « When a device is grabbed by an input handle all events generated
    by the device are delivered only to this handle. Also events injected by other input
    handles are ignored while device is grabbed »).
  - **`ioctl(fd, EVIOCGRAB, 0)`** → `evdev_ungrab()` (`evdev.c:348`) : `dev->grab = NULL`
    (ligne 356), `input_release_device()` (ligne 358). → **libération explicite.**
- **Le grab est auto-libéré à la fermeture du fd** : `evdev_release()` (`evdev.c:426`,
  `.release` de `evdev_fops` **ligne 1296**) appelle **toujours** `evdev_ungrab(evdev,
  client)` puis `evdev_close_device()`. → **Crash de l'app = fd fermés par le kernel = grab
  relâché automatiquement.** C'est le point central du volet « que se passe-t-il si l'app
  crashe ».
- **`EVIOCREVOKE`** (`input.h` **ligne 187** : `_IOW('E', 0x91, int) /* Revoke device
  access */`) : `evdev_revoke()` (`evdev.c:941`) : un **autre** client (root, ou un
  watchdog avec les droits) peut `ioctl(fd_victime, EVIOCREVOKE)` sur le device pour **tuer
  le grab et invalider le fd du grabber** (pose `client->revoked = true`, `evdev_ungrab`,
  `input_flush_device`, réveille le poll en `EPOLLHUP|EPOLLERR`, lignes 941-949). C'est
  l'outil de **recovery external** : un processus tiers peut forcer la libération d'un grab
  « orphelin » même si le process grabber est encore vivant (mais coincé).

### 2.2 Réinjection via uinput (source kernel v7.0, numéros de ligne vérifiés)

- Ouvrir `/dev/uinput` (`O_RDWR|O_NONBLOCK`), `UI_SET_EVBIT`/`UI_SET_KEYBIT`/`UI_SET_RELBIT`
  /`UI_SET_ABSBIT`/`UI_SET_PROPBIT` (capacités), `UI_SET_PHYS`, `UI_DEV_SETUP`
  (`struct uinput_setup` : `id.bustype/vendor/product`, `name`), **`UI_DEV_CREATE`**
  (`uinput.c:939`) → le kernel crée le **device virtuel** (un nouveau `/dev/input/eventN` +
  `inputN` en sysfs) ; puis `write(fd, &struct input_event, sizeof)` pour chaque événement,
  suivi de `EV_SYN/SYN_REPORT` pour valider le report. `UI_DEV_DESTROY` (`uinput.c:943`) ou
  `close` détruit le device virtuel.
- **Le device virtuel est détruit à la fermeture du fd** : `uinput_release()`
  (`drivers/input/misc/uinput.c:775`) → `uinput_destroy_device(udev)` (**ligne 779**). →
  **Crash de l'app = device virtuel auto-détruit.** Pas de « device fantôme » orphelin
  (sauf si le process reste vivant mais ne close pas — cf. recovery §2.4).
- **Le kernel de la machine l'a** : `CONFIG_INPUT_UINPUT=y` (builtin, §1.3.4).
  Le doc kernel officiel (`Documentation/input/uinput.rst`, v7.0) décrit exactement ce flux
  et recommande `libevdev` (« less error-prone than … ioctl calls » — `uinput.rst:27-28`)
  — en Rust, l'équivalent idiomatique est le module `evdev::uinput` (voir volet C).
- **Le réinjecteur doit mimer le device physique** (bus/vendor/product/name/capacités) :
  OpenLogi le documente explicitement (`build_virtual_device`, `linux.rs` — « Mirror the
  physical device's bus/vendor/product/version rather than uinput's default sample ID
  (0x1234/0x5678): libinput and desktop environments key per-device settings off the
  reported vendor and product ID »). Si on réinjecte un clavier, mimer le clavier.

### 2.3 Contraintes Wayland vs X11

- **La capture/réinjection se fait AU NIVEAU du kernel (evdev/uinput), sous le display
  server** : le grab `EVIOCGRAB` capte les événements **avant** qu'ils n'atteignent
  libinput → Wayland (Mutter) ou X11. → **Même chose sur Wayland et X11** : le display
  server est « en aval » du grab, il n'a pas à le connaître. C'est la raison pour laquelle
  les outils de capture clavier (input-remapper, OpenLogi, etc.) fonctionnent sur Wayland
  sans permission du compositor.
- **La différence Wayland vs X11 n'est pas dans la capture mais dans le focus** (volet 3) :
  le *comportement* du réinjecteur (quel profil appliquer) dépend de la fenêtre focale, et
  c'est là que Wayland ferme les portes (pas d'API globale de focus, cf. §3).
- **Sur Wayland, le réinjecteur uinput est invisible pour le focus Wayland** : le clavier
  virtuel réinjecté est un device evdev « classique » ; le compositor (Mutter) le voit via
  libinput comme n'importe quel clavier. Il n'a pas d'app_id distinct (c'est un device, pas
  un client Wayland). → Les touches réinjectées vont à la fenêtre focale **courante** (celle
  qui a le focus clavier du compositor). C'est le comportement voulu (réinjecter dans la
  fenêtre active).
- **Point d'attention** : un grab exclusif sur le **clavier physique** signifie que
  **le compositor ne reçoit plus les touches physiques** tant que le grab est actif. Si le
  réinjecteur ne renvoie pas fidèlement (ou supprime) certaines touches, le **compositeur
  lui-même** (raccourcis globaux GNOME : Super, Alt+Tab, verrouillage, etc.) ne les verra
  plus. C'est le risque principal du grab clavier (vs souris, où OpenLogi limite
  volontairement à ses devices Logitech). **Recommandation** : si HIDra ne doit que
  réinjecter (pas intercepter), ne **pas** grabber le clavier — lire les rapports UBS via
  `hidraw` (non-invasif) et réinjecter via uinput. Le grab `EVIOCGRAB` n'est nécessaire que
  si on veut **supprimer/modifier** des touches avant qu'elles n'atteignent le desktop.
  ⚠️ A trancher au design : HIDra réinjecte-t-il des bindings (nécessite grab) ou
  se contente-t-il de lire UBS et d'injecter (pas de grab) ?

### 2.4 Que se passe-t-il si l'app crashe + stratégies de recovery

**Cas « crash dur » (SIGKILL / SIGSEGV / OOM-kill)** :
- Le kernel ferme tous les fds du process mort →
  - **grab relâché** (`evdev_release` → `evdev_ungrab`, §2.1) ;
  - **device uinput détruit** (`uinput_release` → `uinput_destroy_device`, §2.2) ;
  - le client evdev est détaché.
  → **Le clavier revient à la normale automatiquement. Pas de perte de clavier, pas de grab
  orphelin après un vrai crash.** C'est garanti par le kernel (pas par l'app).

**Cas « app vivante mais coincée » (thread grabber bloqué, app en hang, process zombie
tenant les fds)** :
- Le grab reste actif (fd encore ouvert), le clavier reste capté, le réinjecteur est mort.
  → C'est le seul vrai cas de « clavier perdu ».
- **Stratégies de recovery** (par ordre de préférence) :
  1. **Timeout interne + auto-release** : le thread grabber pose un deadline (ex. si aucun
     événement reçu pendant N secondes, ou si l'emit uinput échoue, → `ioctl(EVIOCGRAB,0)`
     + drop). OpenLogi fait exactement ça : un « supervisor thread » re-grab les devices
     quand ils réapparaissent, et l'emit stop le hook si l'emit uinput échoue. **Recommandé
     comme baseline.**
  2. **Watchdog process externe** : un 2ᵉ process (démarré par le même user service) qui
     surveille la liveness du grabber (ex. un pipe/heartbeat). Sur liveness-perdue, il ouvre
     le device et fait `ioctl(EVIOCREVOKE)` (§2.1) → **force** la libération du grab et
     invalide le fd du grabber, même s'il est coincé. C'est le « kill switch » dernier
     recours. `EVIOCREVOKE` est l'outil kernel prévu à cet effet.
  3. **`kill -9` du process** : ferme les fds → libération auto (§2.4 cas crash). Si le
     process est dans un état où il refuse `kill -9` (D-state), l'`EVIOCREVOKE` par un
     process root reste la seule issue.
  4. **`EVIOCGRAB,0` explicite** au shutdown propre (l'app fait le tidy teardown) ;
     redondant avec le `release` au close mais bon pour la clarté.
- **Pas de timer kernel de « grab lease »** : ⚠️ incertain / **GAP** — je n'ai trouvé
  **aucun** mécanisme kernel qui libère automatiquement un grab « vivant mais inactif »
  après un délai (pas de `EVIOCGRAB` timeout dans `input.h` v7.0, pas de paramètre sysctl
  connu). Toute protection « timeout » doit donc être **appliquée par l'utilisateur**
  (stratégie 1/2). ⚠️ Absence prouvée dans l'UAPI, pas dans un doc → à confirmer exhaustif.

### 2.5 Résumé des garanties (kernel v7.0, sources citées)

| Événement | Grab | Device uinput |
|---|---|---|
| `EVIOCGRAB 1` (1er) | acquis | — |
| `EVIOCGRAB 1` (2e client) | **`EBUSY`** (refus) | — |
| `EVIOCGRAB 0` (même client) | libéré | — |
| `close()` du fd grabber | **libéré** (`evdev_release`) | **détruit** (`uinput_release`) |
| Crash / SIGKILL | **libéré** (fds fermés par kernel) | **détruit** |
| `EVIOCREVOKE` (autre client) | **forcé + fd invalidé** | — |
| App vivante mais hang | **resté actif** → recovery userland (timeout/watchdog) | resté |

---

## 3. Détection du focus de fenêtre sous Wayland

### 3.1 État de l'art des protocoles (sources : XML des protocoles, version des crates)

Il n'y a **pas** de protocole Wayland « standard » unique de focus. Les options :

1. **`wlr-foreign-toplevel-management-unstable-v1`** (wlroots) — XML
   `wayland-protocols-wlr-0.3.12` (`wlr-foreign-toplevel-management-unstable-v1.xml`) :
   - Objet `zwlr_foreign_toplevel_manager_v1` (version 3, event `toplevel` → crée
     `zwlr_foreign_toplevel_handle_v1`), puis par handle : events `title`, **`app_id`**,
     `output_enter/leave`, `state` (avec l'enum `state` dont **`activated` value=2** =
     « the toplevel is active »), `closed` ; requests `activate` (seat), `set_maximized`,
     `set_minimized`, `stop`.
   - → Donne **l'app_id ET l'état activé/focus** (via `state` + `activated`). C'est le
     protocole le plus riche pour « liaison profil par app ».
   - **Exposé par les compositors wlroots** (Sway, Hyprland, river, niri, labwc, Wayfire).
   - **PAS exposé par Mutter/GNOME** ni **KWin** : le KWin (bug KDE 502647, RESOLVED
     INTENTIONAL) renvoie vers son propre protocole `kde-plasma-window-management`.
   - ⚠️ **Pas inclus dans le crate `wayland-protocols` Rust** (vérifié volet C) → scanner le
     XML manuellement avec `wayland-scanner` (crate `wayland-protocols-wlr`).

2. **`ext-foreign-toplevel-list-v1`** (Wayland staging, cross-compositor) — XML
   `wayland-protocols-0.32.13` (`ext-foreign-toplevel-list-unstable-v1.xml`) :
   - Objet `ext_foreign_toplevel_list_v1` (version 1, event `toplevel` →
     `ext_foreign_toplevel_handle_v1`), par handle : events **`title`**, **`app_id`**,
     **`identifier`** (stable), `done`, `closed`.
   - → Donne **l'app_id et un identifier stable**, mais **PAS d'état de focus/activation**
     (les seuls events du handle sont `closed`, `done`, `title`, `app_id`, `identifier` —
     vérifié dans le XML, aucun event `state`). C'est une **liste** de toplevels, pas un
     « focus tracker ».
   - **Support compositor** (table wayland.app) : Sway 1.11 ✓, Hyprland ✓, niri ✓, river ✓,
     labwc ✓, **Mutter ✗, KWin ✗**, Wayfire ✗, Weston ✗, GameScope ✗, Qtile ✗. →
     **Inutile sur la machine cible (GNOME/Mutter).**
   - Inclus dans le crate `wayland-protocols` (feature `staging`).

3. **`xdg-foreign-unstable-v2`** (Wayland, « legacy ») :
   - Exporter/Importer de toplevels (`zxdg_exporter_v2.export_toplevel`,
     `zxdg_importer_v2.import_toplevel`, events `handle`, `destroyed`, `set_parent_of`).
   - → C'est le mécanisme **historique** « exporter/import la fenêtre » (docks,
     pulseaudio). **Mutter l'implémente** (`meta-wayland-xdg-foreign.c`). Mais il ne donne
     **ni app_id ni focus** directement (des « handles » opaques). Pas un choix pour la
     détection de focus.

4. **`kde-plasma-window-management`** (KDE) — XML
   `KDE/plasma-wayland-protocols` (`src/protocols/plasma-window-management.xml`, version 23) :
   - Objet `org_kde_plasma_window_management` : events `window` (nouvelle fenêtre),
     `stacking_order_changed` ; objet `org_kde_plasma_window` avec **`app_id_changed`**
     (app_id), **`state_changed`** (avec l'enum `state` dont **`active` value=0x1** =
     actif), `title_changed`, **`resource_class_changed`** (since 23, la **WM_CLASS**-like
     class), `pid_changed` (since 8), `virtual_desktop_changed`, `activation`, `app_id`, etc.
   - → Donne **app_id + état active + WM_CLASS-like (`resource_class`)** : riche, comme
     wlr-foreign-toplevel. **Exposé uniquement par KWin** (KDE).

5. **`xdg-activation-v1`** (Wayland staging) — XML `wayland-protocols-0.32.13`
   (`xdg-activation-v1.xml`) :
   - `xdg_activation_v1.get_activation_token()` / `activate()` ;
     `xdg_activation_token_v1.set_app_id()` / `.set_surface()` / `.set_serial()` /
     `.commit()`.
   - → C'est le protocole d'**activation** (« demande au compositor d'activer ma surface en
     mon nom, pour un token d'app_id valable ~5 s »). **Ce n'est PAS un focus-tracker** : il
     ne renvoie pas « quelle fenêtre est active » ; il sert à **demander** l'activation.
     Utile seulement si HIDra a lui-même des surfaces à activer (pas le cas du hook
     headless). **Ne pas le confondre** avec une source de focus.

**Synthèse par compositor (machine cible = GNOME/Mutter) :**

| Compositoreur | app_id | focus/active | Source focus |
|---|---|---|---|
| **Mutter / GNOME (cible)** | — (pas de foreign-toplevel) | — | **extension GNOME Shell** (D-Bus) — **AT-SPI2 n'est PAS fiable** (§3.2) |
| KWin / Plasma | `kde-plasma-window-management` (app_id + active + resource_class) | ✓ | ce protocole |
| Sway/Hyprland/river/niri (wlroots) | `wlr-foreign-toplevel-management` (app_id + state/activated) **et/ou** `ext-foreign-toplevel-list` | ✓ (wlr) | wlr-foreign-toplevel |

### 3.2 Le cas GNOME/Mutter : l'extension GNOME Shell est la voie fiable

Sur GNOME Wayland (la machine cible), **aucun** protocole foreign-toplevel n'est exposé
(§3.1.2-4, Mutter). Les deux candidats théoriques sont AT-SPI2 et l'extension GNOME Shell ;
**les tests empiriques sur la machine penchent nettement vers l'extension.**

**(a) AT-SPI2 (accessibilité) via D-Bus — ⚠️ NON fiable pour le focus, testé sur la machine.**
- AT-SPI2 est l'API « accessibility » de GNOME, exposée sur un **bus D-Bus dédié** (l'« a11y
  bus »), pas le session bus. L'adresse se récupère via `org.a11y.Bus.GetAddress` sur le
  session bus (renvoie `unix:path=/run/user/1000/at-spi/bus`).
- L'arbre : `org.a11y.atspi.Registry` → `/org/a11y/atspi/accessible/root` (desktop) →
  enfants = **les applications** → enfants = **les fenêtres** (frames) → (widgets).
- **Test empirique sur la machine** (via Python `gi`/`Atspi`, état `ACTIVE`/`FOCUSED`) :
  ```
  10 apps sur le bus a11y.
  apps avec état ACTIVE        : []            ← AUCUN app n'est ACTIVE
  objets FOCUSED (prof. 2)     : [('gnome-shell','Main stage','window')]  ← seul gnome-shell
  méthodes "focus-like" sur le desktop : ['grab_focus'] (pas de get_focused_object)
  ```
  → **Constat** : sous GNOME Wayland, **aucune application n'est marquée `ACTIVE`** et le
  seul objet `FOCUSED` de l'arbre est le « Main stage » de `gnome-shell` (la scène du
  shell, pas l'app utilisateur). **AT-SPI2 ne permet donc PAS de façon fiable de dire
  « quelle fenêtre d'application a le focus » sur cette machine.** (L'API
  `get_focused_object` n'est pas exposée par le binding `gi` de cette machine ; une
  montée dans l'arbre depuis le widget focal est nécessaire et dépend de la coopération de
  l'app — non garantie.)
- **Limites supplémentaires** :
  - ⚠️ **AT-SPI peut être désactivé** par l'utilisateur (réglages GNOME « Accessibilité »)
    → le bus a11y peut être absent ou vide.
  - Le **nom d'app AT-SPI** n'est pas toujours l'app-id « canonique » (GTK →
    `g_application_id` bon ; Qt/certains → nom d'exécutable ; Electron → nom du binaire).
- **Verdict** : AT-SPI2 sert à **énumérer les apps** et, au mieux, à suivre le focus de
  **widget** si l'app coopère — **pas** à identifier de façon fiable la fenêtre d'app
  focale sur GNOME. **À ne pas prendre comme source primaire du focus.**

**(b) Extension GNOME Shell (D-Bus) — VOIE FIABLE, c'est ce que fait OpenLogi.**
- Un **petit companion** « GNOME Shell extension » (installé + activé dans GNOME) exporte
  sur le session bus l'interface **`org.openlogi.Frontmost`** (chemin
  `/org/openlogi/Frontmost`), avec :
  - method **`GetFocusedWmClass()`** → renvoie la **WM_CLASS** de la fenêtre focale (ou
    `""`) ;
  - signal **`FocusedWmClassChanged(wm_class)`** → émis à chaque changement de focus.
  (Source : `OpenLogi/crates/openlogi-hook/src/linux/foreground/gnome_shell.rs`, proxy
  `zbus`.)
- Le commentaire du code justifie : « GNOME (Mutter) implements neither wlr-foreign-toplevel
  nor any portal for the focused window, and `org.gnome.Shell.Eval` is disabled by default,
  so a privileged GNOME Shell extension is the only way to read the focused window on a
  GNOME Wayland session. »
- **`org.gnome.Shell.Eval` est désactivé par défaut** (sécurité) : testé sur la machine —
  `gdbus call --session --dest org.gnome.Shell --method org.gnome.Shell.Eval "…"` →
  `(false, '')`. → On ne peut pas Eval GNOME Shell sans activer l'option développeur.
  L'**extension** est donc le chemin propre.
- **Avantage décisif** : la **WM_CLASS** est le **même identifiant** que sous X11 → la
  liaison profil est **cohérente entre X11, XWayland et GNOME Wayland** (commentaire
  OpenLogi : « The extension returns the WM_CLASS — not the .desktop id — so the identifier
  matches the X11 backend's, keeping per-app profile keys consistent across X11, XWayland,
  and GNOME Wayland sessions. »).
- **Inconvénient** : nécessite l'installation + activation d'une **extension GNOME Shell**
  (paquet `gnome-shell-extension-*` + `gnome-extensions enable`). C'est la solution la
  plus fiable (pas de dépendance AT-SPI qui peut être désactivée) mais avec une étape
  d'installation.

**Recommandation GNOME** : **extension GNOME Shell (D-Bus)** comme **source primaire** du
focus (la seule qui donne la WM_CLASS de la fenêtre focale de façon fiable, alignée avec le
comportement X11). **AT-SPI2** comme source secondaire / énumération d'apps (fallback
autonome si l'extension est absente), **en acceptant** que la clé passe à l'app-id AT-SPI et
que la fiabilité du « focus exact » est moindre (§3.2a).

### 3.3 X11 (et XWayland) — fallback, limité sous GNOME Wayland

- Sous **X11 pur**, le focus se lit via le property **`_NET_ACTIVE_WINDOW`** de la root
  window + le **`WM_CLASS`** de la fenêtre active (lecture X11 classique, `xprop`/`x11rb` ;
  propriétés standard de la spec EWMH, freedesktop.org). C'est le chemin « universel » et le
  **fallback de tous les cas** (OpenLogi `x11.rs` : « the whole answer on an X11 session and
  the XWayland fallback on every other »).
- Sous **Wayland**, les apps **XWayland** (ex. un Firefox X11, apps legacy) passent quand
  même par X11 → leur `WM_CLASS` est lisible via le fallback X11 **si `DISPLAY`/
  `XAUTHORITY` sont set** (le client X11/XWayland est joignable). Les apps **Wayland
  natives** n'ont pas de `WM_CLASS` lisible par X11.
- ⚠️ **Test empirique sur la machine (session GNOME Wayland, `DISPLAY=:0`,
  `XAUTHORITY=/run/user/1000/.mutter-Xwaylandauth.*`)** :
  ```
  xprop -root _NET_ACTIVE_WINDOW   → window id # 0x400003
  xprop -id 0x400003 WM_CLASS     → WM_CLASS: not found
  xprop -id 0x400003 _NET_WM_PID  → not found
  xprop -root _NET_CLIENT_LIST    → (vide)
  xwininfo -root -tree            → uniquement des fenêtres system (mutter-x11-frames,
                                   ibus-x11, "GNOME Shell", "mutter guard window")
  ```
  → **Constat** : `_NET_ACTIVE_WINDOW` renvoie bien **un** window id, mais **`WM_CLASS` est
  absent** et `_NET_CLIENT_LIST` est vide : la fenêtre « active » renvoyée est une fenêtre
  système du shell (pas une app utilisateur avec une WM_CLASS lisible). **Le fallback
  X11/XWayland n'identifie donc PAS l'app focale quand celle-ci est Wayland-native.** Il ne
  devient utile que lorsqu'**une vraie app X11/XWayland** (avec `WM_CLASS`) est au premier
  plan. ⚠️ (source `xwayland.c` non récupérée directement — Anubis/miroirs 404 ; ce qui
  précède est la vérification empirique + le code de référence OpenLogi, pas une lecture de
  `xwayland.c`.)

### 3.4 Identification par process (nom de process)

- Le « nom de process » (via `/proc/<pid>/comm`, le `WM_CLASS` instancié, ou
  `org.a11y` `Application.Name`) est le **fallback le moins fiable** : il dépend du binaire,
  change selon le launcher, et n'est pas un identifiant d'app stable. À n'utiliser que en
  dernier recours ou pour l'affichage. **Ne pas** le choisir comme clé de liaison profil.

### 3.5 Stratégie de détection recommandée (liaison « profil par application »)

**Architecture : sélection de source unique par process + chaîne de fallback, pas de
polling.** (C'est exactement le design d'OpenLogi, `foreground.rs`, référence locale la plus
proche de HIDra.)

1. **Déterminer le type de session** : `XDG_SESSION_TYPE` (authoritaire si `x11`/`wayland`),
   sinon présence de `WAYLAND_DISPLAY`/`DISPLAY` (code OpenLogi `detect_session_kind`).
2. **Sélectionner UNE source (pas de duplication de transport)** :
   - **Session X11** → `X11Source` (lecture `_NET_ACTIVE_WINDOW` + `WM_CLASS`).
   - **Session Wayland** → enchaîner les candidates Wayland, garder la 1re qui initialise :
     1. **extension GNOME Shell** (Mutter) — donne WM_CLASS + focus (**cible de la machine**) ;
     2. `wlr-foreign-toplevel-management` (sway/hyprland/river/niri) — donne app_id + focus ;
     3. `kde-plasma-window-management` (KWin) — si on veut couvrir KDE ;
     4. **AT-SPI2** (Mutter, sans extension) — fallback autonome, clé = app-id,
        **fiabilité du focus moindre** (§3.2a) ;
     → sinon **fallback X11/XWayland** (résout les fenêtres XWayland ; `None` pour les apps
        Wayland natives — testé §3.3).
   - **`NullSource`** (toujours `None`) si aucune source n'est atteignable → le changement
     de profil par-app « no-ops » proprement plutôt que d'erreur.
3. **Identifier par le bon identifiant** :
   - Sur GNOME via l'extension → **WM_CLASS** (cohérent X11/Wayland) ;
   - Sur GNOME via AT-SPI → **app-id** (GTK `g_application_id`) ;
   - Sur wlroots → **app_id** (xdg-shell) ;
   - Sur KWin → **app_id** (ou `resource_class`).
   - ⚠️ **Piège d'interopérabilité** : les espaces d'identifiants **ne se correspondent pas
     par une règle simple** (WM_CLASS « Firefox » vs app_id « org.mozilla.firefox ») — une
     liaison profil créée sous wlroots ne matchera pas sous GNOME/X11 et inversement. →
     Pour la liaison « profil par application » **sur la machine cible (GNOME)**, **choisir
     la WM_CLASS** (via l'extension GNOME Shell) comme **clé canonique**, car elle est
     stable entre X11, XWayland et GNOME Wayland. Si on ne veut pas d'extension, accepter que
     la clé soit l'app-id et prévoir un **schéma de canonical-id ou des alias par profil**.
4. **Écouter les changements, ne pas poller** : s'abonner au signal de la source
   (extension GNOME `FocusedWmClassChanged`, wlr event `state`/`activated`, X11
   `PropertyNotify` sur `_NET_ACTIVE_WINDOW`), et lire la snapshot par method (ex.
   `GetFocusedWmClass`) pour fermer les races de démarrage. Timeout court sur chaque appel
   D-Bus (OpenLogi `METHOD_TIMEOUT = 5s`).

**Recommandation finale pour HIDra (machine cible GNOME/Mutter Wayland) :**
- **Clé de liaison = `WM_CLASS`** (cohérente X11/XWayland/GNOME-Wayland).
- **Source primaire = extension GNOME Shell (D-Bus)** (la seule qui donne la WM_CLASS du
  focus sur GNOME Wayland de façon fiable, et alignée avec le comportement X11).
- **Fallback = AT-SPI2 (app-id)** si l'extension n'est pas installée/activée (et documenter
  que la clé passe alors à l'app-id — à réconcilier par alias, et que le focus exact est
  moins fiable).
- **Fallback = X11/XWayland `WM_CLASS`** (couvre les apps XWayland partout, et toutes les
  sessions X11 pures ; **inefficace** pour les apps Wayland natives — testé §3.3).
- **`NullSource`** en dernier recours (pas d'erreur, pas de profil appliqué).
- ⚠️ **Point le plus fragile de toute la stack** (également noté par le volet C) : prévoir
  un **mécanisme de dégradation** (ex. focus = dernière fenêtre identifiée si le focus
  précis n'est pas disponible) et un **test par compositor** dans la CI.

---

## 4. Autostart + core headless (systemd user service + activation D-Bus)

### 4.1 Le démon « core » en user service

- **Cible** : `~/.config/systemd/user/hidra-core.service` (unit installée par le paquet dans
  `~/.config/systemd/user/`, activée par `systemctl --user enable`).
- **Pourquoi user service (et pas system service)** : le core est **headless** (pas d'UI) et
  doit tourner **même sans session graphique** (SSH/console) pour : gérer les devices
  (récepteur Bolt), exposer D-Bus, et relancer l'UI à la demande. Un **system** service
  tournerait sous `root` (mauvais : l'accès aux devices est per-user via ACL/seat) et
  n'aurait pas les ACL uaccess (posées pour l'UID de la session active). → **user service**,
  qui tourne sous l'UID de l'utilisateur et hérite de l'environnement de la session.
- **Limiter la dépendance à la session graphique** : un user service tourne **tant que
  l'utilisateur est « connecté » ou a le linger**. ⚠️ **Piège majeur** : par défaut, le
  manager `user@<uid>.service` est **démarré au login et arrêté au logout** ; sans
  **linger**, le user service meurt quand la session graphique se termine. **Solution :
  `loginctl enable-linger <user>`** (persiste le manager user au-delà du logout, le service
  continue sur la console/SSH). Sur cette machine `loginctl show-user aymeric -p Linger` →
  **`Linger=no`** (⚠️ à activer dans l'install). Avec linger, le **user service survit**
  headless — mais **l'ACL uaccess aussi disparaît** : sans session active, le builtin
  uaccess **reset** l'ACL (§1.2) → le daemon headless doit alors compter sur le **groupe**
  `hidra` (fallback §1.4), pas l'ACL. → **C'est le vrai verrou du « robust headless »** :
  linger + règle groupe.
- **L'environnement de la session est-il dispo ?** **Vérifié par
  `systemctl --user show-environment`** : le user manager de cette machine **hérite bien**
  de `WAYLAND_DISPLAY=wayland-0`, `DISPLAY=:0`,
  `XAUTHORITY=/run/user/1000/.mutter-Xwaylandauth.EW9CZ3`,
  `DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus`, `XDG_RUNTIME_DIR=/run/user/1000`
  (logind injecte l'environnement de la session active dans le scope du user manager). Donc :
  - Tant que **la session graphique est active**, le user service a `WAYLAND_DISPLAY` et peut
    lancer l'UI Tauri (volet 4.3) **et** lire le focus (extension GNOME, qui exige une
    session).
  - **Headless pur (pas de session active, SSH seulement)** : le user service tourne (si
    linger) **mais sans `WAYLAND_DISPLAY`** (pas de compositor) → le focus et l'UI sont
    indisponibles (normal), mais la gestion des devices (hidraw/uinput) fonctionne **si**
    l'accès passe par le **groupe** `hidra` (l'ACL uaccess étant reset sans session
    active).
  → **Conclusion** : le « robust headless » = **linger + règle groupe `hidra` + user
    service** ; le « UI + focus » requiert en plus une **session graphique active**
    (indispensable, on ne fait pas de focus sans compositor).

### 4.2 Fichiers unit concrets

**`hidra-core.service`** (démon headless, user) :
```ini
[Unit]
Description=HIDra core (headless device/HID daemon)
Documentation=https://github.com/NetAuraTech/HIDra
After=default.target
# Pour ne s'arrêter qu'avec la session graphique (voir graphical-session.target,
# systemd.special(7)) : optionnel si le core doit survivre headless (linger).
# PartOf=graphical-session.target

[Service]
Type=dbus
# Le binaire prend en charge la notification ready (sd_notify / zbus) :
# il ne se déclare "started" qu'après avoir claimé le nom D-Bus (§4.3).
BusName=net.aura.hidra
ExecStart=/usr/bin/hidra-core
Restart=on-failure
RestartSec=2
# Watchdog : si le core ne "kicks" plus le watchdog, systemd le relance
# (complément au grab-recovery §2.4 : un core mort ne laisse pas un grab orphelin).
WatchdogSec=30s
TimeoutStartSec=20s
TimeoutStopSec=15s
# Nettoyer proprement : SIGTERM (le core libère les grabs + détruit ses uinput) ;
# le kernel fait le reste si crash (cf. §2.4).
KillMode=mixed
UMask=0022
StandardInput=null

[Install]
WantedBy=default.target
```
- **`Type=dbus` + `BusName=`** : le service n'est « démarré » que quand le **nom D-Bus est
  claimé** (systemd attend le claim du `BusName`, pas juste le fork — `systemd.service(5)`,
  v259, verbatim : « Behavior of dbus is similar to simple; however, units of this type must
  have the BusName= specified and the service manager will consider the unit up when the
  specified bus name has been acquired. »). Ça synchronise « le daemon est prêt » avec « il
  est sur le bus ».
- **`Restart=on-failure` + `WatchdogSec`** : la robustesse « le core ne doit jamais rester
  mort » ; combiné à la libération auto des grabs au crash (§2.4), un `kill -9`/crash est
  inoffensif (clavier libre) et le service redémarre.
- **`WantedBy=default.target`** : démarré au login du user. + `loginctl enable-linger` pour
  survivre au logout. ⚠️ `PartOf=graphical-session.target` (systemd.special(7), v259 :
  « stop user services which only apply to a graphical (X, Wayland, etc.) session when the
  session is terminated ») est une **alternative** si on veut que le core s'arrête **avec**
  la session graphique (le cas inverse de linger) — à trancher selon le besoin headless.

**Option headless « toujours dispo » (sans GUI)** : si on veut que le core tourne
**même sans session** (ex. récepteur géré par SSH), le **linger** (ci-dessus) + la **règle
groupe** `hidra` (§1.4 fallback) suffisent. Ne **pas** créer de *system* service (root,
mauvais accès devices, pas d'ACL).

**`hidra-ui.service`** (UI Tauri, lancée à la demande, voir §4.3) :
```ini
[Unit]
Description=HIDra UI (Tauri)
# Ne démarrer que si le core est là (l'UI est un client du core) :
BindsTo=hidra-core.service
After=hidra-core.service

[Service]
Type=simple
# L'UI Tauri est un client GUI : elle a besoin d'un compositor (WAYLAND_DISPLAY)
# et du session bus. Elle est lancée À LA DEMANDE (§4.3), pas au boot.
ExecStart=/usr/bin/hidra-ui
Restart=no
TimeoutStopSec=10s
KillMode=control-group

[Install]
WantedBy=default.target
```
- **`BindsTo`/`After= hidra-core`** : l'UI dépend du core (IPC/D-Bus). Si le core tombe,
  l'UI est stoppée (consistance). ⚠️ `BindsTo` est fort (si le core est désactivé, l'UI
  aussi) ; `PartOf=` est une alternative plus douce. À trancher au design.

### 4.3 Activation D-Bus / « Activator » → lancer l'UI Tauri à la demande sous Wayland

**Problème** : l'UI Tauri (webview Wayland) ne doit **pas** démarrer au boot (c'est la
coque, pas le core). Elle doit démarrer **à la demande** (clic tray, raccourci, ou
`hidra open`) **et** être activable **par D-Bus**.

**Mécanisme « activation D-Bus » (fichier de service D-Bus, pas un unit systemd)** :
- Le **user bus** cherche les `.service` D-Bus dans
  **`$XDG_DATA_DIRS/dbus-1/services`** (spec D-Bus, « Finding session services » : « the
  session bus should search for .service files in `$XDG_DATA_DIRS/dbus-1/services` ») —
  concrètement **`~/.local/share/dbus-1/services/`** (via `$XDG_DATA_HOME`) pour
  l'utilisateur, et `/usr/local/share/dbus-1/services/`, `/usr/share/dbus-1/services/` pour
  le système. **En plus** (extension de l'implémentation de référence `dbus-daemon`, pas de
  la spec — `dbus-daemon(1)`, « standard session service directories ») :
  **`$XDG_RUNTIME_DIR/dbus-1/services`** (ici `/run/user/1000/dbus-1/services/`), avec
  **naming strict** (fichier = nom de bus exact + `.service`) et priorité sur les autres,
  réservé aux services transients créés au runtime par les générateurs systemd. ⚠️ Ce sont
  les chemins **`dbus-1/services`** (pas `dbus-1/user-services`).
- **Fichier `~/.local/share/dbus-1/services/net.aura.hidra.service`** :
  ```ini
  [D-BUS Service]
  Name=net.aura.hidra
  Exec=/usr/bin/hidra-core
  # Lien systemd : si le service D-Bus est "activé" par D-Bus, démarrer l'unit
  # systemd correspondant (au lieu de Exec directement) :
  SystemdService=hidra-core.service
  ```
  - `Exec=` : ce que D-Bus lance **si** on n'utilise pas `SystemdService=` (fallback
    non-systemd).
  - `SystemdService=hidra-core.service` : **si systemd est présent**, l'activation D-Bus
    délègue au **manager systemd user** qui démarre l'unit (avec `Type=dbus` + `BusName=`,
    le « démarré » = nom claimé). C'est le mécanisme « systemd D-Bus activation »
    (`systemd.service(5)`, v259, clé `SystemdService=` : « …use the `SystemdService=`
    option in the corresponding DBus service file … »).
  - ⚠️ **Subtilité user vs system bus** : l'activation se fait **sur le user bus**
    (`DBUS_SESSION_BUS_ADDRESS`), et le `SystemdService=` pointe vers un **user** unit
    (`hidra-core.service`, géré par le **manager user**). Le core est donc **activable par
    n'importe quel client du user bus** (tray, raccourci, `gdbus call --user`).
- **Déclencheur** : `gdbus call --user --dest org.freedesktop.DBus --object-path
  /org/freedesktop/DBus --method org.freedesktop.DBus.StartServiceByName net.aura.hidra 0`
  (ou l'équivalent `zbus::fdo::DBusProxy::start_service_by_name`, volet C) → D-Bus voit que
  le nom n'est pas claimé → lit le fichier service → démarre (via `SystemdService=`) le
  core → le core claim `net.aura.hidra` → D-Bus répond. **Le core, pas l'UI.**

**Lancer l'UI (et pas le core) à la demande :**
- **Le core reste le « vrai » service D-Bus activable** (`net.aura.hidra`, ci-dessus).
- **L'UI est lancée** soit :
  - par **le core lui-même** : quand un client appelle une method « show UI » sur
    `net.aura.hidra`, le core fait `systemctl --user start hidra-ui.service` (ou `zbus_systemd`
    pure-Rust, volet C) **si** `WAYLAND_DISPLAY` est dispo (sinon no-op + log « pas de
    compositor »). C'est le **pattern le plus simple et le plus robuste** : l'UI n'est
    **jamais** activée directement par D-Bus ; elle est **commandée par le core** (qui
    détient l'état « y a-t-il un compositor »).
  - par un **activator GNOME Shell** (extension) qui, au clic, appelle `StartServiceByName`
    sur un **nom dédié UI** (ex. `net.aura.hidra.ui`) mappé sur `hidra-ui.service` via un
    2ᵉ fichier D-BUS service (`~/.local/share/dbus-1/services/net.aura.hidra.ui.service`,
    `SystemdService=hidra-ui.service`). (Optionnel.)
- ⚠️ **L'UI a besoin d'un compositor** : `hidra-ui.service` démarre **uniquement si
  `WAYLAND_DISPLAY` est set** (logind l'injecte dans le scope user quand la session est
  active — vérifié §4.1). **Headless (pas de session) → pas d'UI** (attendu). Le core gère
  ça : il ne lance l'UI que si `WAYLAND_DISPLAY` (ou `DISPLAY`) est présent.
- **Recommandation** : préférer le **pattern « le core commande l'UI via
  `systemctl --user start hidra-ui` »** (plus simple, une seule source d'activation, le
  core détient la connaissance du compositor). Le fichier `net.aura.hidra.ui.service` n'est
  utile que si on veut que **d'autres** clients (pas le core) activent l'UI directement.

### 4.4 Autostart (XDG) — démarrer le **core** au login

- Le **core** (headless) doit démarrer **au login**, même sans GUI. Deux options :
  1. **`systemctl --user enable hidra-core`** (unit `WantedBy=default.target`) : le
     `default.target` du manager user est pullé **à la création de la session** (par logind).
     Avec `loginctl enable-linger`, le core tourne **aussi** sans session (linger). →
     **C'est le mécanisme principal** (pas un `.desktop`).
  2. **Fichier `.desktop` XDG** (`~/.config/autostart/hidra-core.desktop`, spec
     [autostart](https://specifications.freedesktop.org/autostart-spec/latest/)) :
     l'exécuter au login du **desktop** (GNOME). Utile **uniquement** si on veut que le core
     démarre **spécifiquement** quand GNOME démarre (redundant avec l'option 1 sous GNOME).
     Spécifiquement **pas** fiable « headless » (l'autostart XDG est déclenché par le
     **desktop**, pas par logind) → **ne pas** en faire la base de la robustesse headless
     (l'option 1 + linger est la base).
- **`OnlyShowIn=` / `X-GNOME-Autostart=`** (spec autostart) : pour limiter le `.desktop` à
  GNOME si on en met un.
- ⚠️ **Ne pas mélanger** : le **core** = systemd user unit + linger (robuste, headless) ;
  l'**UI** = **jamais** en autostart XDG (elle est à la demande, §4.3). Si on met un
  `.desktop` pour l'UI, il faut `Hidden=true` par défaut. **Recommandation** : **pas** de
  `.desktop` d'autostart pour l'UI (à la demande uniquement).

### 4.5 Résumé du schéma d'autostart/activation (recommandation HIDra)

```
Boot
  └─(logind, au login ou avec linger)→ user@<uid>.service (manager user)
        └─ default.target → hidra-core.service (Type=dbus, BusName=net.aura.hidra)
              ├─ claim net.aura.hidra (D-Bus activable par n'importe quel client user-bus)
              ├─ gère /dev/hidraw (ACL/groupe §1) + /dev/uinput (§2)
              └─ WATCHDOG (WatchdogSec=30s) + Restart=on-failure
                      │
         (session graphique active, WAYLAND_DISPLAY injecté — vérifié §4.1)
                      │
    clic tray / raccourci / StartServiceByName("net.aura.hidra") → method "show UI"
                      │
              └─ core : si WAYLAND_DISPLAY dispo → systemctl --user start hidra-ui.service
                           └─ hidra-ui (Tauri, Type=simple, BindsTo=hidra-core)
                              └─ UI Wayland (webview) ; BindsTo ⇒ stoppée si core tombe
```

- **Verrou rootless headless** : **`loginctl enable-linger`** + **règle groupe `hidra`**
  (l'ACL uaccess est reset sans session active, §1.2) → le core tourne et accède aux
  devices headless ; le focus et l'UI exigent une session graphique (indispensable).
- **Le `+` ACL / le `WAYLAND_DISPLAY` ne suffisent pas** à eux seuls (voir les pièges §1.2
  et §4.1) ; c'est la **combinaison** linger + groupe + user service qui est robuste.

### 4.6 Fichiers à livrer (checklist)

- `70-hidra.rules` (udev, §1.4) — `uaccess` + `static_node=uinput` (+ variante groupe
  `hidra` fallback headless, §1.4).
- `~/.config/systemd/user/hidra-core.service` (§4.2).
- `~/.config/systemd/user/hidra-ui.service` (§4.2).
- `~/.local/share/dbus-1/services/net.aura.hidra.service`
  (`SystemdService=hidra-core.service`) (§4.3).
- Optionnel : `~/.local/share/dbus-1/services/net.aura.hidra.ui.service`
  (`SystemdService=hidra-ui.service`) (§4.3).
- `loginctl enable-linger <user>` (commande d'install, pas un fichier) (§4.1).
- Pas de `.desktop` d'autostart pour l'UI (§4.4) ; éventuel `hidra-core.desktop` avec
  `Hidden=true` (redundant) si on veut la visibilité dans « Apps au démarrage ».

---

## 5. Gaps et points à trancher

- **GAP (kernel)** : aucun mécanisme kernel de « grab lease » / timeout auto-libération du
  grab (absence prouvée dans l'UAPI `input.h` v7.0 ; pas de sysctl connu). Toute protection
  « clavier perdu » doit être userland (timeout/watchdog/`EVIOCREVOKE`). ⚠️ À confirmer
  exhaustif (recherche kernel) si on veut le prouver.
- **⚠️ incertain — seccomp conteneur** : le seccomp Docker par défaut autorise `ioctl`
  (pas de liste noire des numéros d'ioctl input) ; le verrou conteneur pour uinput serait le
  **device node absent**, pas le seccomp. Non testé sur la machine.
- **⚠️ incertain — AppArmor** : non-lu en non-root (`aa-status` requis) ; pour un binaire
  vanilla (non-snap) je **n'attends pas** de blocage par AppArmor sur les nodes (le contrôle
  est udev+ACL), mais à valider avec `sudo aa-status` au développement.
- **⚠️ incertain — KWin/Ubuntu 26.04** : version de `kde-plasma-window-management`
  supportée, et si le KWin d'Ubuntu 26.04 l'expose (le bug 502647 dit que KWin l'offre à la
  place de wlr-foreign-toplevel). La machine cible est GNOME (pas KWin) → ne bloque pas,
  mais bon à savoir si on veut couvrir KDE.
- **⚠️ incertain — xwayland.c** : la source `hw/wayland/xwayland.c` n'a pas pu être
  récupérée directement (gitlab Anubis / miroirs 404). Les affirmations XWayland (§3.3)
  reposent sur la **vérification empirique** (`xprop`/`xwininfo`) + le code de référence
  OpenLogi `x11.rs`, pas sur une lecture de `xwayland.c`.
- **À trancher au design** : HIDra **réinjecte-t-il** des bindings (nécessite `EVIOCGRAB`
  sur le clavier, §2.3) ou se contente-t-il de **lire UBS via hidraw et d'injecter** via
  uinput **sans** grab (non-invasif, pas de risque de « clavier capté ») ? Ça change
  profondément la section 2 (et la règle udev : le bloc `event*` ne sert que si capture
  exclusive — et limité aux **pointeurs** `ID_INPUT_MOUSE`).
- **À trancher** : clé de liaison profil = **WM_CLASS** (cohérente X11/Wayland, nécessite
  extension GNOME ou X11) vs **app-id** (AT-SPI/wlr/kde, mais namespace différent, nécessite
  canonical-id/alias pour réconcilier). La machine cible (GNOME) pousse vers **WM_CLASS +
  extension GNOME Shell** (pattern OpenLogi, référence locale) — **AT-SPI2 n'est pas fiable
  pour le focus** (testé §3.2a).
- **À valider au build** : le user manager expose-t-il bien `org.freedesktop.systemd1` sur
  le user bus (pour que `zbus_systemd` pilote le manager user, volet C) — ⚠️ noté comme gap
  partiel par le volet C.
- **À valider au build** : l'extension GNOME Shell d'HIDra devra être installée + activée
  (paquet `gnome-shell-extension-*` + `gnome-extensions enable`) pour que la source primaire
  du focus (§3.2b) soit disponible ; sans elle, dégradation vers AT-SPI2 (app-id) +
  X11/XWayland (limité, §3.3).

## 6. Sources principales (consultées, versions)

**Kernel Linux v7.0** (= kernel cible `7.0.0-44-generic`, tag `v7.0` de `torvalds/linux`) :
- `drivers/input/evdev.c` — `evdev_grab` (l.332), `-EBUSY` (l.337), `input_grab_device`
  (l.339), `evdev_ungrab` (l.348), `input_release_device` (l.358), `evdev_release` (l.426),
  `evdev_revoke` (l.941), `.release` (l.1296).
- `drivers/input/input.c` — `input_pass_values` (l.111-128, grab-check),
  `input_grab_device` (l.520-533, doc l.512-519).
- `drivers/input/misc/uinput.c` — `uinput_open` (l.398), `uinput_release` (l.775) →
  `uinput_destroy_device` (l.779/297), `UI_DEV_CREATE` (l.939), `UI_DEV_DESTROY` (l.943),
  `uinput_misc` (l.1159, **sans `.mode`**), `module_misc_device` (l.1164),
  `MODULE_ALIAS("devname:uinput")` (l.1167).
- `drivers/hid/hidraw.c` — `hidraw_class` (l.35), `device_create(&hidraw_class, …)` (l.628).
- `drivers/base/devtmpfs.c` — commentaire de tête (l.6-15), `req.mode = 0600` (l.144).
- `drivers/char/misc.c` — `misc_devnode` (l.169, ne pose un mode que si `c->mode`).
- `include/uapi/linux/input.h` — `EVIOCGRAB` (l.186), `EVIOCREVOKE` (l.187).
- `include/uapi/linux/uinput.h` — `UI_*`, `UINPUT_VERSION`.
- `Documentation/input/uinput.rst` (recommandation libevdev, l.24-32),
  `Documentation/input/userio.rst`, `drivers/input/Kconfig` (`CONFIG_INPUT_UINPUT`).
- `/boot/config-7.0.0-44-generic` (machine) — `CONFIG_INPUT_EVDEV=y`,
  `CONFIG_INPUT_UINPUT=y` (builtin), `CONFIG_HIDRAW=y`.

**systemd/udev v259** (Ubuntu 259.9-0ubuntu0.1, tarball `systemd-259`) :
- `src/udev/udev-builtin-uaccess.c` (à la racine `src/udev/`, **pas** `src/udev/builtin/`) —
  le builtin `uaccess` : `EVENT_UDEV_WORKER` (l.16), `umask(0022)` (l.21),
  `logind_running()` (l.24), `sd_seat_get_active` (l.42), `devnode_acl(fd, uid)` (l.53),
  reset `devnode_acl(fd, 0)` (l.61-63).
- `src/udev/udev-node.c` — « upgrade » mode 0660 si groupe sans mode (l.657-659).
- man `systemd.service(5)` (`Type=dbus`, `BusName=`, `SystemdService=`, `WatchdogSec=`,
  `Restart=`), `systemd.special(7)` (`graphical-session.target`, `default.target`),
  `loginctl(1)` (`enable-linger`).

**Règles udev de la machine** (vérifiées `dpkg -S` / lecture directe) :
- stock : `50-udev-default.rules` (paquet `udev` : l.18 `hidraw` hwdb, l.51 `input`
  GROUP), `70-uaccess.rules` (paquet `systemd` : joystick l.69, AV/wallet/3D-mouse, **pas**
  clavier/souris/hidraw génériques), `71-seat.rules` (paquet `systemd`),
  `73-seat-late.rules` (paquet `systemd`, l.16 `RUN{builtin}+="uaccess"`).
- packagées (tiers) : `60-solaar.rules` (paquet **`solaar`** 1.1.19-1, l.6 uinput +
  hidraw Logitech), `60-steam-input.rules` (paquet **`steam-launcher`**, l.5 uinput).
- locale : `/etc/udev/rules.d/72-signalrgb.rules` (`KERNEL=="hidraw*"` +
  `SUBSYSTEMS=="usb", ATTRS{idVendor}=="046d"` → `GROUP="plugdev", MODE="0660",
  TAG+="uaccess"`).
- **référence (repo, non installée sur la machine)** :
  `OpenLogi/packaging/linux/udev/70-openlogi.rules` (pattern `uaccess` + `ID_INPUT_MOUSE`).

**Protocoles Wayland (XML, version des crates Rust)** :
- `wlr-foreign-toplevel-management-unstable-v1` (crate `wayland-protocols-wlr` 0.3.12) —
  `zwlr_foreign_toplevel_handle_v1`, enum `state` `activated`=2, `app_id`, `title`,
  `activate`.
- `ext-foreign-toplevel-list-unstable-v1` (crate `wayland-protocols` 0.32.13) — handle
  `title`/`app_id`/`identifier`/`done`/`closed`, **pas de state**.
- `xdg-activation-v1` (crate `wayland-protocols` 0.32.13) — `get_activation_token` /
  `activate` / `set_app_id` (protocole d'activation, **pas** un focus-tracker).
- `kde-plasma-window-management` (repo `KDE/plasma-wayland-protocols`, version 23) —
  `org_kde_plasma_window`, enum `state` `active`=0x1, `app_id`, `resource_class` (since 23).

**Compositors** : Mutter (GNOME — seulement `xdg-foreign` implémenté, **pas**
foreign-toplevel), KWin (bug KDE 502647, RESOLVED INTENTIONAL → `kde-plasma-window-management`),
wlroots (Sway/Hyprland/river/niri).

**Spéc D-Bus** (freedesktop) : « Finding session services » — le session bus cherche les
`.service` dans `$XDG_DATA_DIRS/dbus-1/services` (→ `~/.local/share/dbus-1/services/`,
`/usr/share/dbus-1/services/`), et `SystemdService=` délègue l'activation au manager
systemd.

**Références locales** (code, repo `NetAuraTech/HIDra`) :
- `OpenLogi/crates/openlogi-hook/src/linux.rs` (+ `linux/foreground.rs`, `gnome_shell.rs`,
  `x11.rs`) — grab/uinput + focus + extension GNOME `org.openlogi.Frontmost`
  (`GetFocusedWmClass` / `FocusedWmClassChanged`).
- `OpenLogi/crates/openlogi-permissions/src/udev.rs` + `linux.rs` — install des règles +
  probes d'accès.
- `OpenLogi/crates/openlogi-agent/src/autostart/linux.rs` — systemd user unit autostart.
- `OpenLogi/packaging/linux/udev/70-openlogi.rules` (+ `docs/INSTALL-linux.md`),
  `Solaar/rules.d/42-logitech-unify-permissions.rules` (+ `docs/installation.md`).

**Vérifications empiriques sur la machine** (2026-11-30) :
- `stat`/`getfacl` de `/dev/uinput` (23 hidraw, 20 event), `/dev/hidraw0`,
  `/dev/input/event{0,4,5}`.
- `open()` rootless : `uinput` OK, `hidraw0` OK, `event4`/`event5` (USB-Logitech) OK,
  `event0` (int, root:input) → EACCES.
- `modinfo uinput` → `builtin` ; `/boot/config` → `CONFIG_INPUT_UINPUT=y`.
- `dpkg -S` sur chaque règle (origine `udev`/`systemd`/`solaar`/`steam-launcher`/locale).
- `loginctl show-user aymeric -p Linger` → `Linger=no`.
- `systemctl --user show-environment` → `WAYLAND_DISPLAY=wayland-0`, `DISPLAY=:0`,
  `XAUTHORITY=…`, `DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus`.
- énumération **AT-SPI2** (`gi`/`Atspi`) : 10 apps, **aucun** app `ACTIVE`, seul
  `gnome-shell` « Main stage » `FOCUSED`, pas de `get_focused_object` dans le binding →
  **focus non fiable par AT-SPI**.
- sondes **X11/XWayland** (`DISPLAY=:0`, `XAUTHORITY` mutter) : `_NET_ACTIVE_WINDOW` → un
  window id, mais `WM_CLASS`/`_NET_WM_PID` **absents** et `_NET_CLIENT_LIST` vide pour les
  apps Wayland natives → **fallback X11 limité**.
- `gdbus` `org.gnome.Shell.Eval` → `(false,'')` (désactivé).
- `aa=Y`, `/sys/kernel/security/lockdown` = `[none]`.
