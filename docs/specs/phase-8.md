# Phase 8 — Titres natifs et contrôleur web : spec d'ensemble et plan

- **Statut** : **proposée** le 2026-12-02, à valider (questions § 8)
- **Date** : 2026-12-02
- **Références** : BRIEF §12 (décisions ouvertes : moteur de titres natif, UI web de contrôle à
  distance), décisions du mainteneur du 2026-12-02 (ROADMAP) ; ADR 0003 (couche de
  commandes), ADR 0005 (couleur), ADR 0009 (input HTML), ADR 0012 (API), ADR 0014 (titres de
  la MultiView : `skrifa` + `ab_glyph_rasterizer`, thread `vma-titles`), ADR 0019 (serveur
  HTTPS des invités, liens), ADR 0020 (automates, images partagées) ;
  [`api-compat.md`](api-compat.md), [`api-native.md`](api-native.md),
  [`raccourcis.md`](raccourcis.md) ; guide public de la référence (« Title », « GT Title
  Designer », « Data Sources », « Web Controller », « Title Editor », « Shortcut Function
  Reference », catégorie Title), lu le 2026-12-02 pour les gestes et le vocabulaire
  seulement : aucun texte, aucune image, aucun modèle repris.
- **Entrée en phase** : restent ouverts E9 (Companion réel, Phase 5), les checklists sur
  matériel (Phases 6 et 7, reportées), la 3ᵉ passe Windows de la partenaire.

## 1. Périmètre

Deux sujets indépendants, chacun avec sa revue. **Recommandé : les titres d'abord** (Q1) :
ils servent à toutes les émissions de la partenaire (bandeaux, score, chrono), ne demandent
ni CEF ni réseau, et la page « Titres » du contrôleur web en dépend.

| Sous-phase | Sujet | Pourquoi à cette place |
|---|---|---|
| **8A** | **Titres natifs** (texte et formes dessinés par VMA, sans CEF) | Le plus utile à l'antenne ; plus léger que l'input HTML et sans le démarrage de CEF sous Windows (Phase 4, ⏸) ; donne à l'API compat les fonctions de titres que Companion envoie (`SetText`, chrono…) |
| **8B** | **Contrôleur web** (tablette, téléphone) | S'appuie sur l'API et sur les raccourcis (faits) ; sa page « Titres » édite les titres de 8A |

### 8A — Titres natifs

**Ce que décrit la référence** (résumé dans nos mots) : un input « Titre » a des champs
nommés (textes, images, couleurs). L'opératrice les modifie en direct (« Live ») ou garde des
jeux de textes (préréglages). Le titre a des animations d'entrée et de sortie, jouées quand
il entre ou sort d'un overlay. Il peut avoir un compte à rebours (durée, format, à l'envers),
un bandeau défilant (ticker), et des champs remplis par une source de données (CSV, tableur,
JSON, XML, RSS…), avec la ligne choisie à la main ou en avance automatique. Des modèles sont
fournis (bandeau bas, tableau de score), et un éditeur graphique à part crée les siens.

**Ce que fait VMA (proposition)** :
- **Input « Titre »** (`InputSpec::Title`), avec du **canal alpha** : il se pose en overlay
  1–4 comme un input HTML, ou plein cadre au Program.
- **Modèles fournis** (Q4), réglables (couleurs, police, taille, position, marges, logo) :
  - **Bandeau** (bas d'écran) : Nom + Fonction, une ou deux lignes, logo facultatif ;
  - **Titre** : une ligne ou deux, centrées ou placées ;
  - **Score** : deux équipes (noms courts, couleurs), deux scores, période, **chrono** ;
    pensé pour le handball d'abord (BRIEF §1), utilisable pour d'autres sports ;
  - **Chrono / compte à rebours** seul ;
  - **Bandeau défilant** (ticker) : texte qui défile, vitesse réglable.
- **Pas d'éditeur graphique dans la Phase 8** : un modèle est un fichier JSON propre à VMA
  (format versionné, ADR 0021), fourni avec VMA ; écrire son propre modèle à la main est
  possible et documenté. Un éditeur viendra plus tard s'il est demandé.
- **Champs** : textes, images (PNG / JPEG, visibles ou non), couleurs, nombres (scores).
  Chacun a un **nom** (« Nom », « Score1 »…) et un **numéro**, comme le demandent les
  fonctions compat (`SelectedName` / `SelectedIndex`).
- **Édition** : dans les réglages de l'input, chaque champ ; « En direct » coché, chaque
  frappe va à l'antenne ; décoché, « Mettre à jour » envoie tout d'un coup (Q4). **Préréglages**
  : « Enregistrer comme préréglage », rappel, suivant / précédent ; import / export CSV.
- **Animations** : entrée et sortie (fondu, glissé d'un côté, volet), durée réglable, jouées
  quand le titre entre ou sort d'un overlay, ou par `TitleBeginAnimation`
  (`TransitionIn` / `TransitionOut`). Calculées dans le shader à partir de l'index d'image :
  rien à préparer par image, le rendu reste sans allocation.
- **Chrono** : durée, sens (décompte ou montée), format (`mm:ss`, `m:ss.d`, `hh:mm:ss`),
  arrêt à zéro ; daté sur l'horloge maître (index d'image *n*), jamais sur l'heure murale :
  il reste juste au dixième et ne dérive pas.
- **Sources de données** (Q5) : fichiers **CSV et JSON locaux**, relus quand ils changent ;
  une ligne choisie (à la main, suivante / précédente, avance automatique toutes les *n* s,
  en boucle) ; un champ lié à une colonne. Tableur, Google Sheets, XML et RSS : plus tard.
- **Polices** : celles fournies avec VMA (licences ouvertes : Ubuntu, déjà embarquée, et une
  ou deux autres, OFL ou Apache-2.0, choisies dans l'ADR), ou un fichier `.ttf` / `.otf`
  choisi par l'opératrice et gardé avec le projet (comme les médias). Pas de liste des polices
  du système dans la Phase 8.

### 8B — Contrôleur web

**Ce que décrit la référence** (résumé) : une page servie par le logiciel, pour tablettes et
téléphones du réseau local ; des pages Raccourcis (boutons avec titre, description, couleur,
image ou vignette), Mélangeur, Tally (le téléphone devient lampe de tally), Éditeur de titres
(champs, « Mettre à jour », préréglages), et d'autres (flux, dessin). Mot de passe
facultatif, pages ouvertes sans mot de passe au choix, accès limité au réseau local par
défaut.

**Ce que fait VMA (proposition)** :
- **Servi par VMA**, sur le runtime de l'API (ADR 0012), sur **son propre port** (8092,
  réglable). Une page embarquée dans le binaire, comme celle des invités (Q2 : HTML, CSS et
  JavaScript sans outil de construction, pas de Node.js dans le build).
- **Pages** (Q7) :
  - **Raccourcis** : une grille de boutons, ceux des raccourcis (globaux et du projet) marqués
    « Montrer dans le contrôleur web », avec un **titre**, une **couleur** et, au choix, la
    **vignette** de l'input visé (champs ajoutés à `Shortcut`, tous facultatifs). Un appui
    lance le raccourci comme la touche du clavier.
  - **Mélangeur** : Preview et Program en vignettes, la grille des inputs (clic : Preview),
    Cut, les quatre boutons de transition, Quick Play, FTB, les overlays 1–4, l'état
    d'enregistrement et de stream.
  - **Titres** : la liste des inputs Titre ; pour chacun, ses champs, « Mettre à jour »,
    « Revenir », les préréglages ; le score avec des boutons +1 / −1 ; le chrono (départ,
    pause, remise à zéro).
  - **Tally** : choisir un input ; l'écran entier passe au rouge (Program), au vert
    (Preview) ou au noir. Pour une caméra sans lampe de tally.
- **Images** : les vignettes de 320×180 que la 7C produit déjà pour les automates
  (`PluginFrames`, relues hors du rendu, 10 / s au plus), codées en **JPEG** sur un thread de
  l'API et envoyées par WebSocket (5 / s par page au plus) ; aucune charge de plus sur le
  rendu quand aucune page ne les demande.
- **Commandes** : la page envoie des **appels compat** (le même vocabulaire que les
  raccourcis et Companion), changés en `Command` par `compat::resolve`. Au journal, la source
  `Web` (nouvelle) ; le garde-fou des automates les compte comme gestes de l'opératrice.
- **Accès** (Q3) : fermé tant qu'il n'est pas ouvert dans Réglages → Contrôleur web. Ouvert,
  il écoute sur le réseau local et demande un **lien** (jeton aléatoire de 128 bits, comme
  ceux des invités) montré en **QR code** dans les réglages : on le scanne avec la tablette,
  elle garde un cookie de session ; « Nouveau lien » déconnecte toutes les tablettes. Mot de
  passe en plus, facultatif. HTTP sur le réseau local (comme la référence) ; HTTPS avec le
  certificat des invités en option.
- **Sur tablette et téléphone** : grands boutons (48 px au moins), disposition qui suit la
  largeur, rien qui demande un survol ; marche dans Safari (iPad, iPhone) et Chrome
  (Android), vérifié sur les appareils de la partenaire (checklist).

### Hors Phase 8
Éditeur graphique de modèles ; tableur, Google Sheets, XML, RSS ; polices du système ; texte
de droite à gauche et écritures complexes (la Phase 8 dessine le latin, accents compris) ;
pages du contrôleur pour le son, le replay et les PTZ (les raccourcis les couvrent) ; voir le
flux dans la page ; dessin sur l'image ; accès depuis Internet. **Aide par IA pour les
titres** (Q8) : hors du moteur, plus tard, comme un automate qui passe par l'API (remplir les
noms depuis une feuille de match, proposer une mise en page, corriger l'orthographe).

## 2. Architecture

```
            vma-control (State : InputSpec::Title, champs, chrono, préréglages)
                 │ plan (seqlock)                         ▲ Command (Ui / Api / Web)
                 ▼                                        │
 vma-titles ──► mise en page ──► atlas de glyphes ──► rendu : quads de texte + formes
 (thread)       (quand un champ change)  (texture)      + animation (uniforms, index n)
                                                          │
                                                   calque Rgba16Float à alpha prémultiplié
                                                   → overlays 1–4 / Program (Mixer)

 vma-api (tokio) : /controle (page) ── WebSocket ── appels compat → compat::resolve
                   images : PluginFrames ─► JPEG (thread de l'API) ─► WebSocket
```

- **Texte** : la mise en page et la rastérisation se font sur `vma-titles` (ADR 0014),
  jamais sur le thread de rendu ni sur `vma-control`. Les glyphes vont dans un **atlas** par
  police et taille ; un texte devient une liste de quads (position, glyphe). Changer un texte
  ou le chiffre d'un chrono ne demande qu'une nouvelle liste de quads, publiée par une
  version (comme les titres de la MultiView). Les chiffres sont rastérisés d'avance : le
  chrono change à chaque image sans rien rastériser.
- **Formes** (rectangles, arrondis, dégradés, contours) : dessinées dans le shader.
- **Couleur** (ADR 0005) : valeurs R'G'B' Rec.709, couverture des glyphes en alpha
  prémultiplié, calque `Rgba16Float` comme les autres.
- **État** : le titre, ses champs, son préréglage, son chrono (départ en index d'image *n*,
  pause, durée) sont dans `State` : journal, rejeu, projet. Le moteur calcule la valeur du
  chrono depuis *n* : un rejeu redonne les mêmes images.
- **Contrôleur web** : un module `vma_api::web` (axum, comme `guests`) ; jamais de verrou
  partagé avec le rendu ; les images viennent du même anneau que celles des automates.

## 3. Critères d'acceptation

| # | Critère | Preuve |
|---|---|---|
| H1 | Chaque modèle fourni, rendu en 1080p, est identique à son image de référence (texte accentué, logo, alpha) | golden frames |
| H2 | Un champ changé (`SetText`) apparaît à l'antenne sous **2 images** ; le rendu reste sans allocation et sans attente (compteur d'allocations du thread de rendu) | test moteur |
| H3 | Animation d'entrée et de sortie à l'entrée et à la sortie d'un overlay, même durée que réglée, images identiques au rejeu | golden frames, rejeu du journal |
| H4 | Chrono : sur 10 min simulées à 50p et à 59,94p, la valeur affichée correspond à *n* au dixième près ; pause, reprise, ajustement, remise à zéro | test moteur |
| H5 | Fonctions compat des titres (`SetText`, `SetTextColour`, `SetColor`, `SetImage`, `SetTextVisible*`, `SetImageVisible*`, `SetCountdown`, `StartCountdown`, `PauseCountdown`, `StopCountdown`, `AdjustCountdown`, `ChangeCountdown`, `SelectTitlePreset`, `Next/PreviousTitlePreset`, `TitleBeginAnimation`, `DataSourceNextRow` / `PreviousRow` / `SelectRow`) → commandes ; le XML montre les champs ; dans le catalogue des raccourcis | tests `vma-api` |
| H6 | Source CSV / JSON : le champ lié suit la ligne choisie, l'avance automatique, la boucle ; un fichier changé est relu ; un fichier absent ou mal formé ne fait jamais tomber VMA (« source illisible ») | tests |
| H7 | Préréglages : enregistrer, rappeler, suivant / précédent, import / export CSV ; gardés dans le projet | tests |
| H8 | Coût : 4 titres animés en overlay et un chrono à 1080p50 tiennent dans le budget de rendu (BRIEF §8) ; temps GPU mesuré | test ignoré sur la machine de dev, chiffres dans la ROADMAP |
| H9 | Contrôleur : fermé par défaut ; sans lien valide, aucune page ni API (401) ; « Nouveau lien » déconnecte les sessions ; mot de passe facultatif | tests `vma-api` |
| H10 | Contrôleur : un appui sur un bouton de raccourci, du mélangeur ou des titres envoie les commandes de l'appel compat, journalisées avec la source `Web` | tests `vma-api` |
| H11 | Contrôleur : images de Preview, Program et des inputs à 5 / s par page ; aucune relecture GPU quand aucune page ne regarde ; 8 pages ouvertes sans image manquée au Program | test, soak |
| H12 | Page Tally : rouge, vert, noir selon l'état, en moins de 200 ms | test (Chromium sans fenêtre) |
| H13 | La page marche dans Chromium sans fenêtre (essai de bout en bout : se connecter par le lien, couper, éditer un titre) ; checklist sur les tablettes et téléphones de la partenaire | test ignoré + checklist |
| H14 | Soak de 20 min : montage D11, 4 titres en overlay (score avec chrono, bandeau lié à un CSV en avance automatique), 4 pages du contrôleur ouvertes qui envoient des appels ; 0 image manquée ou répétée | soak `--titles-load --web-load` |

## 4. Plan (une étape = un commit testé ; arrêt pour revue après chaque sous-phase)

**8A — Titres natifs**
1. ADR 0021 (format des modèles, rendu du texte, polices, chrono), à valider.
2. Texte : mise en page, atlas, quads, sur `vma-titles` ; golden d'un texte accentué.
3. Compositor : calque de titre (formes, texte, alpha, animations par uniforms) ; H1, H3.
4. Moteur : `InputSpec::Title`, champs, commandes, chrono daté sur *n*, projet ; H2, H4.
5. Modèles fournis (bandeau, titre, score, chrono, défilant), golden de chacun.
6. UI : ajout, édition des champs (en direct ou « Mettre à jour »), préréglages ; H7.
7. API compat et native, XML, catalogue des raccourcis ; H5.
8. Sources de données CSV / JSON ; H6.
9. Mesure de coût (H8), soak de 20 min, checklist, **revue**.

**8B — Contrôleur web**
1. ADR 0022 (accès : lien, QR code, session, mot de passe ; transport ; images JPEG), à valider.
2. Serveur `vma_api::web`, accès et sessions, réglages et QR code ; H9.
3. WebSocket : état, tally, appels compat (source `Web`) ; H10.
4. Images JPEG à la demande ; H11.
5. Page : Mélangeur et Raccourcis (champs d'affichage des raccourcis dans l'éditeur).
6. Page : Titres et Tally ; H12.
7. Essai Chromium de bout en bout (H13), outil `--web-load`, soak H14, checklist, **revue**.

## 5. Dépendances prévues
| Crate | Licence | Pour |
|---|---|---|
| `jpeg-encoder` 0.7 (pur Rust, sans dépendance) | (MIT OR Apache-2.0) AND IJG | 8B : images du contrôleur. IJG est permissive mais demande une mention (« À propos ») et une exception dans `deny.toml` : à trancher dans l'ADR 0022 (autre choix : l'encodeur JPEG de la crate `image`, plus lourde) |
| `csv` 1.4 | Unlicense OR MIT (MIT retenue) | 8A : sources de données CSV |
| polices fournies (une ou deux, à choisir dans l'ADR 0021) | OFL 1.1 ou Apache-2.0 | 8A |

`skrifa`, `ab_glyph_rasterizer`, `axum`, `serde_json`, `qrcode`, `getrandom` sont déjà là.
Chaque ajout passe par `cargo deny` et est noté dans `Cargo.toml`.

## 6. Risques
- **Texte** : sans moteur de mise en forme (*shaping*), pas de ligatures ni d'écritures
  complexes ; le crénage simple est lu dans la police si elle en a. Suffisant pour le
  français et les noms latins ; un moteur de mise en forme (ADR) si besoin plus tard.
- **Coût GPU** des titres animés à côté de 4 overlays HTML : mesuré (H8) avant la revue.
- **Sécurité du contrôleur** : n'importe qui sur le réseau avec le lien pilote l'émission ;
  d'où fermé par défaut, lien révocable, mot de passe en option, HTTPS en option.
- **Safari sur iPad / iPhone** : WebSocket et JPEG sont standard, mais la mise en page est à
  vérifier sur les appareils de la partenaire.
- **Compatibilité Companion** : le module envoie `SetText` avec `SelectedName` ; noms de
  champs à vérifier sur son trafic (comme E8).

## 7. Décisions déjà prises (2026-12-02, mainteneur)
Moteur de titres natif : oui. Contrôleur web : oui. Aide par IA : à étudier, hors du moteur.
Nom VMA ; macOS et préparation d'une version à la fin.

## 8. Questions au mainteneur (recommandation en premier)
- **Q1 — Ordre.** **Recommandé** : 8A (titres) puis 8B (contrôleur web), une revue après
  chacune.
- **Q2 — Technique de la page web.** **Recommandé** : HTML, CSS et JavaScript embarqués, sans
  outil de construction (comme la page des invités) : le build reste `cargo build`, sans
  Node.js. Autre choix : React (l'écosystème de votre application d'overlays), au prix d'une
  chaîne Node.js dans le build et la CI.
- **Q3 — Accès au contrôleur.** **Recommandé** : fermé par défaut ; ouvert, un lien à jeton
  montré en QR code (cookie de session sur la tablette), « Nouveau lien » pour tout couper,
  mot de passe facultatif, HTTP sur le réseau local, HTTPS en option.
- **Q4 — Titres de la Phase 8.** **Recommandé** : les cinq modèles fournis (bandeau, titre,
  score, chrono, défilant), réglables, sans éditeur graphique ; édition « En direct » ou
  « Mettre à jour ».
- **Q5 — Sources de données.** **Recommandé** : CSV et JSON locaux dans la Phase 8 ; tableur
  (XLSX), Google Sheets, XML, RSS plus tard, sur demande.
- **Q6 — Score : +1 / −1.** La référence ne documente pas de fonction pour ajouter à un
  nombre. **Recommandé** : une commande native et une fonction propre à VMA,
  `AdjustTitleNumber` (`Value` = +1, −1…), dans le catalogue des raccourcis, marquée « propre
  à VMA » ; Companion ne la connaît pas, mais un raccourci ou le contrôleur web l'utilisent.
- **Q7 — Pages du contrôleur.** **Recommandé** : Raccourcis, Mélangeur, Titres, Tally. Le
  son, le replay et les PTZ passent par les raccourcis.
- **Q8 — Aide par IA pour les titres.** **Recommandé** : hors de la Phase 8 ; plus tard, comme
  un automate qui passe par l'API (jamais dans le rendu).
