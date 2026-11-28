# ADR 0019 — Invités à distance (WebRTC, WHIP / WHEP)

- **Statut** : **accepté** le 2026-11-28 (le mainteneur a retenu les trois recommandations des
  questions A–C)
- **Date** : 2026-11-28
- **Contexte** : [`phase-7.md`](../specs/phase-7.md) (7B, décisions Q6–Q8, critères G6–G8,
  G11) ; ADR 0004 (`vma-io`, GStreamer lié dynamiquement), ADR 0007 (audio), ADR 0012 (API),
  ADR 0013 (projet) ; RFC 9725 (WHIP), draft WHEP de l'IETF

## Constat : l'essai du 2026-11-28
La spec laissait deux voies ouvertes : `webrtcbin` (gst-plugins-bad) derrière notre propre
signalisation, ou les éléments `whipserversrc` / `whepserversink` de gst-plugins-rs
(`gst-plugin-webrtc`). J'ai fait l'essai de la première, avec Chromium 156 sans fenêtre (fausse
caméra et faux micro) et un client GStreamer. Le code est archivé dans
[`tests/trials/webrtc-whip-whep/`](../../tests/trials/webrtc-whip-whep/), hors du workspace.
Résultats, en boucle locale sur la machine de dev (GStreamer 1.28.8, libnice 0.1.24) :

| Essai | Résultat |
|---|---|
| Client GStreamer → VMA (WHIP, VP8 + Opus, 720p50) | négocié en 452 ms ; 50 images/s et 50 paquets Opus/s ; écart max 28 ms |
| Chromium → VMA (WHIP) | VP8 et H264 (contrainte de base 42e01f, mode 1) reçus et décodés, Opus aussi ; 1280×720 à 50 images/s |
| VMA → Chromium (WHEP) | VP8 à 50 images/s et Opus lus, 0 perte, tampon de gigue côté navigateur 6 ms (image) et 70 ms (son) |
| 4 invités GStreamer simultanés, 720p50 | aucun paquet perdu ; serveur à 1,6 cœur sur 24 (décodage VP8 logiciel), 86 threads |
| Collecte ICE (sans trickle) | ≈ 200 ms par session |

Trois défauts trouvés pendant l'essai, qui fixent le code de négociation :
1. **Sans préférences de codec**, `webrtcbin` accepte tout ce que le navigateur propose
   (G722, PCMU, AV1, VP9…). Il faut donc lire l'offre et ne répondre qu'avec nos codecs.
2. **Sans l'extension transport-cc** dans la réponse, le navigateur n'a pas de retour de
   congestion : il reste à 320×180, « limité par la bande passante ». Avec l'extension
   reprise de l'offre, il monte à 1280×720 (`limit: none`).
3. **Pour le retour (WHEP)**, les numéros de payload doivent être ceux de l'offre. Avec les
   nôtres, la session se connecte mais le navigateur jette tout.

## Décision
1. **`webrtcbin` derrière notre propre signalisation WHIP / WHEP.** Je ne prends pas
   `gst-plugin-webrtc`, pour quatre raisons :
   - son `whipserversrc` ouvre son propre serveur HTTP (warp), un par élément, donc un port
     par invité ;
   - il ne connaît pas nos jetons d'invitation ;
   - il ajoute reqwest, warp, rustls et aws-lc à l'arbre des dépendances ;
   - il utilise lui-même `webrtcbin`.

   La négociation à écrire est courte : offre → réponse → collecte ICE → `201 Created`. Elle
   a été validée par l'essai.
2. **Signalisation sur le runtime de `vma-api`** (axum, déjà là), mais sur un **écouteur à
   part**, le « serveur des invités » :
   - port **8443** par défaut, ouvert sur le réseau local ;
   - seulement la page de l'invité, `POST /whip/<lien>`, `POST /whep/<lien>` et le `DELETE`
     des sessions ;
   - il n'écoute que tant qu'un lien d'invité existe.

   L'API de contrôle reste sur 127.0.0.1 (ADR 0012) : un invité n'y a jamais accès.
3. **Sans trickle ICE** : la réponse part une fois la collecte finie (≈ 200 ms). Un `PATCH`
   reçoit `405`, ce que RFC 9725 permet. Les logiciels d'émission et notre page font de même.
   Pas de STUN ni de TURN par défaut. Les deux se règlent : STUN au choix de l'opérateur,
   TURN fourni par lui (Q8).
4. **Codecs.**
   - **Reçus** :
     - vidéo **VP8** ou **H264** (contrainte de base, mode 1 : celui des logiciels
       d'émission) ;
     - son **Opus**.

     Le décodage passe par les décodeurs déjà utilisés (libvpx BSD, openh264 BSD, matériel
     quand il existe).
   - **Retour** :
     - **H264** par l'échelle d'encodeurs des sorties (matériel d'abord, openh264 sinon),
       VP8 logiciel en repli si le client ne prend pas H264 ;
     - **encodé une seule fois** pour tous les invités, en 1280×720 par défaut, à partir du
       Program NV12 de l'`OutputHub` (comme une sortie) ;
     - le son *mix-minus* est propre à chaque invité : un encodeur Opus par invité.
   - Payloads, extensions (transport-cc) et retours RTCP (NACK, PLI) sont toujours repris
     de l'offre.
5. **Un invité est un input** (`InputSpec::Guest`, 4 au plus, Q7) :
   - son pipeline vit dans `vma-io` comme une capture : `webrtcbin` → décodeur → NV12 calé
     sur les ticks (Pacer), son → anneau de `vma-audio` ;
   - l'image et le son sont datés par la synchro RTP / RTCP de `webrtcbin`, ramenée à
     l'horloge de flux comme les autres inputs live ;
   - une perte du réseau (ICE `disconnected` ou `failed`, plus de paquets) met l'input en
     « signal perdu » ; il repart quand l'invité se reconnecte.
6. **Mix-minus** : un bus de `vma-audio` par invité, égal au Master moins l'input de cet
   invité (amendement de l'ADR 0007, à écrire à l'étape du retour).
7. **Liens d'invitation** (G8) :
   - un lien = un invité = un jeton aléatoire de 128 bits, porté par le chemin du lien et
     par `Authorization: Bearer` pour les clients WHIP ;
   - le jeton n'est jamais écrit en clair (journal, logs, état, projet : `Secret`, comme les
     clés de stream) ;
   - la révocation coupe la session tout de suite et refuse le jeton ensuite ;
   - le lien est rangé avec les clés de stream (`secrets.json`, ADR 0013).
8. **HTTPS.**
   - Un navigateur n'ouvre la caméra que sur une page sécurisée. `http://` ne suffit que sur
     la machine elle-même (`localhost`), **pas sur le réseau local**.
   - Le serveur des invités parle donc **HTTPS** (rustls, avec `ring` déjà dans l'arbre),
     avec un certificat fourni par l'opérateur ou, à défaut, un **certificat auto-signé
     généré par VMA** (`rcgen`, MIT / Apache-2.0). L'invité accepte alors l'avertissement de
     son navigateur une fois (question A).
   - Pour Internet : un tunnel HTTPS ou un certificat fourni par l'opérateur, et un TURN
     s'il en faut. Le tout est documenté (Q8).
9. **Dépendances nouvelles** :
   - liaisons `gstreamer-webrtc` et `gstreamer-sdp` 0.25 (MIT OR Apache-2.0) ;
   - côté GStreamer, liés dynamiquement comme aujourd'hui : `webrtcbin`, `dtls`, `srtp`,
     `nice` (libnice LGPL-2.1 / MPL-1.1), `rtpmanager`, `vpx`, `opus` ;
   - pour le HTTPS : `rustls`, `tokio-rustls` et `rcgen`.

   La CI Ubuntu ajoute le paquet `gstreamer1.0-nice`. La CI Windows vérifie que l'installeur
   (`ADDLOCAL=ALL`) fournit bien `nice` et `webrtcbin`.

## Conséquences
- Chaque invité ajoute une vingtaine de threads GStreamer (`webrtcbin`, libnice, DTLS) et
  environ 0,4 cœur de décodage logiciel en 720p50. Rien de tout cela n'est dans le thread de
  rendu : celui-ci ne voit que des images NV12 déjà décodées, comme pour une capture.
- La synchro image / son d'un invité (G6) n'avait pas été mesurée par l'essai. Elle l'est
  depuis le 2026-11-28 (flash et bip depuis le client de test) : de 0 à 1,8 ms. Il a fallu
  passer le tampon de gigue en `buffer-mode=none` (`io-gst.md` § « Phase 7B »). La latence
  de bout en bout reste à mesurer.
- Les navigateurs mobiles (Safari iOS surtout) et le certificat auto-signé sont à vérifier
  sur de vrais appareils, à la checklist de fin de 7B.
- Le serveur des invités est le premier port de VMA ouvert sur le réseau. Il n'écoute que
  si un lien existe, ne sert que les routes des invités, et chaque requête demande un jeton
  valide.

## Questions au mainteneur (tranchées le 2026-11-28 : la recommandation, chaque fois)
- **A — HTTPS sur le réseau local.** **Recommandé** : VMA génère un certificat auto-signé
  (l'invité accepte un avertissement une fois), et l'opérateur peut en fournir un vrai à la
  place. Alternative : seulement un certificat fourni par l'opérateur. C'est plus propre,
  mais rien ne marche sans lui.
- **B — « Jeton à usage unique » (G8).** **Recommandé** : un lien sert à un seul invité, une
  session à la fois (une deuxième connexion est refusée tant que la première vit). Il reste
  valable pour se **reconnecter** après une coupure, jusqu'à sa révocation. Alternative :
  strictement une seule connexion, et toute coupure du réseau demande un nouveau lien.
- **C — Retour vers l'invité.** **Recommandé** : le Program en 1280×720, et le *mix-minus*.
  Alternative : un choix par invité entre Program, Preview et MultiView. C'est plus souple,
  mais il faut un encodeur par vue choisie.
