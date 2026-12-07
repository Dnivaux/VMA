# ADR 0022 — Contrôleur web : accès, transport, images

- **Statut** : **proposé** le 2026-12-07. Le mainteneur a demandé de terminer 8B et 8C sans
  s'arrêter aux revues (« termine 8B 8C ») ; l'accès suit sa réponse à Q3 de
  [`phase-8.md`](../specs/phase-8.md) (la recommandation). Les choix internes sont pris ici ;
  ce qui change pour l'opératrice est listé en fin d'ADR, à valider à la revue.
- **Date** : 2026-12-07
- **Contexte** : [`phase-8.md`](../specs/phase-8.md) § 1 (8C) et critères H11–H14 ; ADR 0012
  (API de contrôle, runtime tokio à part), ADR 0019 (serveur des invités : page embarquée,
  certificat, QR code), ADR 0020 (images des automates, `PluginFrames`), `raccourcis.md`.

## Constat
- L'API tourne sur son propre runtime tokio (ADR 0012) ; `axum` sert déjà l'API native, l'API
  compat HTTP et le serveur des invités, qui embarque sa page (HTML, CSS, JavaScript sans
  outil de construction) et montre son lien en QR code (`qrcode`).
- Les appels compat (`Function=Cut&Input=3`) sont changés en `Command` par
  `compat::resolve`, le même code pour les raccourcis, Companion et l'API.
- `PluginFrames` (ADR 0020) relit les vignettes 320 × 180 du Program et des inputs, au plus
  10 fois par seconde, **seulement tant que quelqu'un les veut** (`set_fps`).
- `image` 0.25 est déjà dans le binaire (par egui et les titres), avec son encodeur JPEG.

## Décisions

### 1. Un serveur à part, fermé par défaut
- `vma_api::web` : un routeur `axum` sur le runtime de l'API, **son propre port** (8092,
  réglable). Il ne démarre que si « Réglages → Contrôleur web → Ouvert » est coché ; ouvert,
  il écoute sur toutes les interfaces (le réseau local : c'est son but).
- Les réglages (ouvert, port, mot de passe facultatif, HTTPS) vont dans `settings.json` avec
  ceux de l'API ; « Appliquer » ferme le serveur et le rouvre.

### 2. Le lien, la session, le mot de passe
- **Lien** : un jeton aléatoire de 128 bits (`getrandom`), en hexadécimal, gardé dans
  `settings.json` : le QR code reste bon d'une émission à l'autre. Le lien est
  `http://<adresse de la machine>:8092/?k=<jeton>` ; « Nouveau lien » tire un autre jeton.
- **Session** : la première visite par le lien pose un cookie `vma_web` (`HttpOnly`,
  `SameSite=Strict`, un an) puis renvoie vers `/` sans le jeton dans l'adresse. Le cookie
  vaut le jeton ; avec un mot de passe, le jeton suivi d'un second secret aléatoire de
  128 bits, tiré quand le mot de passe est posé et gardé avec lui (le cookie n'est donné
  qu'après le mot de passe). Changer de jeton ou de mot de passe rend tous les cookies
  faux : **toutes les tablettes sont déconnectées**, leurs WebSocket fermées à la vérification
  suivante (chaque seconde).
- **Sans cookie valide** : 401 pour tout (page, WebSocket, images), sauf la page qui demande
  le mot de passe quand le lien est bon. Comparaison en temps constant ; une seconde
  d'attente après un mot de passe faux.
- **HTTPS** en option, avec le certificat du serveur des invités (fourni ou fabriqué,
  ADR 0019) ; HTTP par défaut sur le réseau local.

### 3. Une WebSocket par page, ce qui change seulement
- `GET /ws` (cookie vérifié) : messages JSON du serveur vers la page :
  `{"state": {...}}` à l'ouverture, puis seulement les **parties qui changent** (`inputs`,
  `mix` : Preview / Program / transitions / overlays / FTB, `outputs` : enregistrement et
  stream, `shortcuts`, `match`, `titles`, `tally`), relues à chaque nouvelle version de
  l'état (au plus 20 fois par seconde).
- De la page vers le serveur : `{"id": 7, "call": {"Function": "Cut", "Input": "3"}}`, un
  **appel compat**, changé en commandes par `compat::resolve` et envoyé avec la source
  **`Web`** (nouvelle, journalisée ; le garde-fou des automates la compte comme un geste de
  l'opératrice) ; la réponse `{"id": 7, "ok": true}` ou `{"id": 7, "error": "…"}`.
- `{"images": ["program", "preview", "inputs"]}` : les images que la page veut voir (rien
  par défaut).

### 4. Les images : JPEG à la demande
- Tant qu'au moins une page veut des images, le serveur demande 5 lectures par seconde à
  `PluginFrames` ; aucune page : 0, **aucune relecture GPU**.
- Un thread `vma-web-jpeg` (pas le runtime : l'encodage prend quelques millisecondes)
  code en JPEG (qualité 75, `image::codecs::jpeg`) les vignettes voulues, une fois pour
  toutes les pages, et les envoie en messages binaires : `[1 octet : 0 Program, 1 Preview,
  2 input][4 octets : numéro de l'input][JPEG]`. Au plus 5 images par seconde et par page ;
  une page lente perd des images, jamais l'état.

### 5. La page
- Embarquée dans le binaire (`include_str!`), HTML, CSS et JavaScript modernes, **sans
  framework ni outil de construction** ; pages Raccourcis, Mélangeur, Match, Titres, Tally
  (onglets) ; grands boutons (48 px au moins), disposition qui suit la largeur, rien qui
  demande un survol ; Safari (iPad, iPhone) et Chrome (Android).
- Les raccourcis gagnent trois champs facultatifs : « Montrer dans le contrôleur web »,
  un **titre**, une **couleur** (et la vignette de l'input visé si la page en montre).

## Conséquences
- Une nouvelle surface réseau : fermée par défaut, lien révocable, mot de passe en option.
- Rien de neuf dans le binaire : `axum` (WebSocket), `image` (JPEG), `getrandom`, `qrcode`
  y sont déjà.
- Le rendu n'est pas touché : les images passent par `PluginFrames`, déjà mesuré (7C).

## Écartés
- **Un framework web** (React, Svelte…) : un outil de construction et des téléchargements
  pour une page de quelques centaines de lignes (Q2).
- **Un jeton par tablette** : plus de réglages pour un gain faible en régie ; « Nouveau
  lien » suffit à fermer la porte.
- **Envoyer la vidéo** (MJPEG continu, WebRTC) : hors phase (spec § « Hors Phase 8 »).
- **`jpeg-encoder`** : licence IJG à part ; l'encodeur d'`image` suffit à 320 × 180.

## Ce qui change pour l'opératrice (à valider à la revue)
1. « Réglages → Contrôleur web » : Ouvert, port, mot de passe, HTTPS, le QR code et
   « Nouveau lien ».
2. Le lien reste le même d'une émission à l'autre tant qu'on ne clique pas « Nouveau lien ».
3. Dans l'éditeur de raccourcis : « Montrer dans le contrôleur web », titre, couleur.
