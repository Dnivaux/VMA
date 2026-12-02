# API native

- **Statut** : mise en œuvre le 2026-11-11 (Phase 5 étape 5, ADR 0012) ; critères E10, E11 de
  [`phase-5.md`](phase-5.md)
- **Adresse** : `http://127.0.0.1:8090` par défaut (cette machine seulement, ADR 0012 § 3).
  Réglages → API de contrôle : « Accessible depuis le réseau » (0.0.0.0, avec un
  avertissement), les trois ports, l'état de chaque serveur, « Appliquer » (les API sont
  fermées puis rouvertes) ; gardés dans `settings.json` du dossier de configuration. Un port
  qui ne s'ouvre pas est signalé dans la barre du haut ; `--no-api` les ferme toutes.

L'API native est la porte des outils maison, du futur agent IA et d'une future UI web. Elle
ne touche jamais l'état : elle envoie des `Command`, exactement celles de l'UI, journalisées
avec la source `api`, et lit l'état que `vma-control` publie.

## `POST /commands`
Corps : **une** `Command` en JSON, sous la forme du journal (`docs/specs/commands.md`) :
`"Cut"`, `{"Transition":{"button":1}}`, `{"SetPreview":{"input":3}}`,
`{"AddInput":{"spec":{"Color":{"color":{"r":200,"g":0,"b":0}}},"name":"Rouge"}}`…
Les inputs sont désignés par leur `id` (champ `id` de `GET /state`).

Replay (Phase 6, les commandes de l'UI) : `"StartReplayRecording"`,
`{"ReplayMark":{"mark":{"Last":{"seconds":5}}}}` (`"In"`, `"Out"`, `"Cancel"` ; l'instant est
celui où `vma-control` la reçoit), `{"ReplayPlayEvent":{"id":null}}` (le dernier),
`{"ReplaySpeed":{"percent":50}}`, `{"ReplayAngle":{"input":4}}`, `{"ReplayAuto":{"id":null}}`
(« Rejouer »), `{"SetReplaySound":{"sound":"Master"}}` (« Master de l'instant » ; `"Camera"` par
défaut), `"StartIso"`… ; l'état du replay est dans `replay` de `GET /state`.

Son d'une caméra : `{"SetCaptureAudio":{"input":2,"device":"alsa:alsa_input.usb-Mic"}}`
(`"device":null` : aucun) ; les périphériques audio ne sont pas listés par l'API (réglages de
l'input dans l'interface).

Caméras PTZ (Phase 7A, ADR 0018) : `{"SetPtzCamera":{"input":2,"address":{"transport":"Udp","host":"192.168.1.90","port":52381}}}`
(`"address":null` : plus PTZ), `{"Ptz":{"input":2,"action":{"Move":{"direction":"UpLeft","speed":80}}}}`
(`"Stop"`), `{"Ptz":{"input":2,"action":{"Zoom":{"In":30}}}}` (`"Stop"`, `{"Out":…}` ; de
même `Focus`), `{"FocusMode":"Auto"}`, `"FocusOnce"`, `"Home"`, `{"Save":4}`,
`{"Recall":{"preset":4,"confirmed":true}}` (sans `confirmed`, refusé si la caméra est à
l'antenne) ; un input virtuel : `{"AddInput":{"spec":{"PtzView":{"camera":"<clé>","preset":4}},"name":"Large"}}`.
L'état (adresse, préréglages enregistrés, liaison) est dans `inputs[n].ptz` de `GET /state`,
le rappel en attente dans `ptz_held`. Test : `native::ptz_commands`.

Invités à distance (Phase 7B, ADR 0019, [`guests.md`](guests.md)) :
- **Ajouter** : `{"AddInput":{"spec":{"Guest":{"token":"<32 caractères hexadécimaux>"}},"name":"Invitée"}}`.
  C'est le client qui tire le lien, 128 bits aléatoires, un par invité ; il le garde pour le
  donner à l'invité, car le lien n'est jamais relu par l'API.
- **Changer le lien** : `{"SetGuestLink":{"input":5,"token":"<nouveau lien>"}}`. Avec
  `"token":""`, le lien est révoqué. Dans les deux cas, la session en cours s'arrête.
- **Dans `GET /state`** : le lien est écrit `***`, et l'état de l'invité est le `status` de
  son input.
- **Pour l'invité** : la page `https://<machine>:8443/invite/<lien>`, ou, pour un logiciel
  d'émission, l'URL WHIP `https://<machine>:8443/whip` avec le lien en jeton Bearer.

| Code | Corps | Quand |
|---|---|---|
| 200 | `{"id": 17, "result": "ok"}` | appliquée |
| 422 | `{"id": 17, "result": "rejected", "error": "…"}` | refusée par le moteur (raison en anglais, comme dans le journal) |
| 400 | `{"error": "not a command: …"}` | ce n'est pas une `Command` |
| 503 | `{"error": "the command queue is full"}` | file pleine (1 024 commandes en attente) ou moteur arrêté |
| 504 | `{"error": "the engine did not answer in time"}` | pas de réponse en 2 s |

Corps de 1 Mio au plus (un `LoadProject` complet y tient).

## `GET /state`
L'état complet en JSON (`vma_engine::State` sérialisé, `version` comprise). Les secrets
(clés de stream, phrases SRT, liens des invités) y sont écrits `***`. Ses champs suivent ceux du moteur : un
client doit ignorer ceux qu'il ne connaît pas.

## `GET /tally`
Un objet par input, dans l'ordre d'affichage :
`{"number": 2, "key": "…", "name": "Caméra 2", "program": true, "preview": false}`.
`program` : vu à l'antenne, c'est-à-dire au Program, dans un overlay entré, ou entrant par
une transition (T-Bar : dès qu'elle a bougé) ; `preview` : en Preview (`phase-5.md` Q11).

## `GET /events` (WebSocket)
Messages texte JSON, du serveur vers le client :
- `{"type": "state", "state": {…}}` : à la connexion, puis à chaque nouvelle version de
  l'état ;
- `{"type": "tally", "tally": […]}` : à la connexion, puis quand le tally change (après le
  `state` qui le change).

Seul l'état le plus récent part : un client lent saute des versions, rien ne s'accumule ;
un client qui ne lit plus pendant 5 s est déconnecté. Les messages du client sont ignorés
(les pings reçoivent leur pong).

## `GET /automate` (WebSocket, Phase 7C, ADR 0020)
Le canal d'un **automate** : un programme à part qui commute à la place de l'opératrice
(le réalisateur au son `vma-auto`, un plugin maison, une IA). Messages texte JSON.

1. Le client se présente, dans les 5 s : `{"type": "hello", "name": "Réalisateur au son"}`
   (1 à 64 caractères ; 16 automates au plus). Sinon : `{"type": "error", "error": "…"}` et
   la connexion est fermée.
2. VMA répond `{"type": "welcome", "id": 3}` (numéro de la connexion), puis envoie `state` et
   `tally` comme `/events`. L'automate apparaît dans `state.automation.automates`.
3. Le client envoie `{"type": "command", "id": <n'importe quelle valeur JSON>, "command":
   {…}}` (une `Command`, comme `POST /commands`). Réponse : `{"type": "result", "id": …,
   "result": "ok"}`, ou `"result": "rejected"` avec `"error"` (raison du moteur), ou
   `"result": "failed"` (moteur arrêté, pas de réponse en 2 s).
4. Un message illisible reçoit `{"type": "error", …}` ; la connexion reste ouverte.

Les commandes d'un automate sont journalisées avec `"source": {"automate": 3}` et son nom
(`"by"`). Le **garde-fou** les refuse :
- `the automates are off (« Automate »)` : le bouton « Automate » est coupé (il l'est à
  chaque démarrage) ;
- `the operator holds the controls` : l'opératrice a fait un geste de commutation (Preview,
  Cut, transition, T-Bar, overlay, FTB, replay) depuis l'UI ou une API il y a moins de
  `state.automation.hold_secs` secondes (30 par défaut) ; la fin est
  `state.automation.held_until_ms` (heure UTC en ms) ;
- `only the operator may do this` : `SetAutomation`, `SetAutomationHold`, `AutomateJoined`,
  `AutomateLeft`, `SetShortcuts`.

Une commande refusée n'est pas gardée : l'automate décide de nouveau quand l'état change. Quand
la connexion se ferme (ou tombe), l'automate disparaît de l'état.

### Niveaux audio (ADR 0020 § 6)
`{"type": "subscribe", "levels": {"hz": 20}}` (1 à 20 par seconde ; `0` arrête) : réponse
`{"type": "subscribed", "levels": {"hz": 20}}`, puis à ce rythme :
```json
{"type": "levels",
 "inputs": [{"number": 1, "key": "…",
             "before": {"peak": [-6.0, -12.0], "rms": [-20.0, null]},
             "after":  {"peak": [-12.0, -18.1], "rms": [-26.0, null]}}],
 "buses": {"master": {"before": {…}, "after": {…}}, "a": {…}, "b": {…}}}
```
Par canal (gauche, droite), en dBFS au dixième, `null` pour le silence : `peak`, crête du
dernier bloc ; `rms`, sur les 300 dernières ms ; `before` / `after` : avant et après le fader
(et la coupure). Seuls les inputs qui ont du son sont listés. Les vumètres sont lus à ce rythme
sans passer par `vma-control` ; un client lent saute des envois. Sans son (VMA sans
`vma-audio`) : `{"type": "error", "error": "no audio levels (VMA runs without sound)"}`.

### Images (ADR 0020 § 5)
`{"type": "subscribe", "pictures": {"fps": 10}}` (1 à 10 par seconde ; `0` arrête) : VMA
relit à ce rythme le Program et chaque input en vignettes de 320 × 180, et les écrit dans un
fichier partagé en mémoire (`/dev/shm/vma-pictures-<pid>` sous Linux, dossier temporaire
ailleurs ; lisible par cet utilisateur seulement : un automate sur une autre machine n'a pas
d'images). Réponse :
```json
{"type": "subscribed",
 "pictures": {"fps": 10, "path": "/dev/shm/vma-pictures-4242", "width": 320, "height": 180,
              "cells": 65, "header_bytes": 64, "bank_bytes": 14980096,
              "pixels_offset": 4096, "cell_entry_bytes": 48}}
```
Disposition du fichier (petit-boutiste) :

| Où | Quoi |
|---|---|
| 0 | `VMAPICT1` |
| 8, 12, 16 | version (1), largeur, hauteur (`u32`) |
| 20, 24, 28 | cellules au plus (65), octets d'une banque, octets de l'en-tête (64) |
| 32 | `published` (`u64`) : lectures écrites ; la dernière est dans la banque `(published − 1) % 2` |
| 40 | `writing` (`u64`) : la lecture en cours d'écriture |
| banque *b* : 64 + *b* × `bank_bytes` | `u64` index d'image maître *n* ; `u32` cellules ; puis 48 octets par cellule : `u32` id de l'input (`0xFFFFFFFF` : le Program), `u32` son numéro (0 : le Program), 36 octets sa clé (ASCII) |
| banque + 4096 | les pixels : 230 400 octets par cellule, RGBA8, lignes de 1280 octets, R'G'B' Rec.709 pleine plage, opaques ; le Program d'abord |

Lecture : `published` (acquire), copie de la banque, puis `writing` : la copie est entière si
`writing < published + 2`, sinon relire. Exemple de lecteur : `vma_api::pictures::read_latest`.
Les relectures ne tournent que tant qu'un automate est abonné ; le fichier disparaît à la
fermeture de l'API. Pas de rendu (moteur sans GPU) : `{"type": "error", "error": "no pictures
(VMA runs without its render engine)"}`.
