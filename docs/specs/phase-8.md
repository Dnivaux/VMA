# Phase 8 — Titres natifs, équipes et match, contrôleur web : spec d'ensemble et plan

- **Statut** : **validée** le 2026-12-02 (réponses du mainteneur aux questions Q1–Q8, § 8 ;
  la demande sur les équipes et les scores ajoute la sous-phase 8B)
- **Date** : 2026-12-02
- **Références** : BRIEF §1 (sport, handball d'abord) et §12 (moteur de titres natif, UI web
  de contrôle à distance), décisions du mainteneur du 2026-12-02 (ROADMAP) ; ADR 0003
  (commandes), ADR 0005 (couleur), ADR 0009 (input HTML), ADR 0012 (API), ADR 0014 (titres
  de la MultiView : `skrifa` + `ab_glyph_rasterizer`, thread `vma-titles`), ADR 0019 (serveur
  HTTPS des invités, liens), ADR 0020 (automates, images partagées) ;
  [`api-compat.md`](api-compat.md), [`api-native.md`](api-native.md),
  [`raccourcis.md`](raccourcis.md) ; guide public de la référence (« Title », « GT Title
  Designer », « Data Sources », « Web Controller », « Title Editor », « Shortcut Function
  Reference », catégorie Title), lu le 2026-12-02 pour les gestes et le vocabulaire
  seulement : aucun texte, aucune image, aucun modèle repris.
- **Entrée en phase** : restent ouverts E9 (Companion réel, Phase 5), les checklists sur
  matériel (Phases 6 et 7, reportées), la 3ᵉ passe Windows de la partenaire.

## 1. Périmètre

Trois sous-phases, chacune avec sa revue, dans cet ordre (Q1 : oui) :

| Sous-phase | Sujet | Pourquoi à cette place |
|---|---|---|
| **8A** | **Titres natifs** : le moteur (texte, formes, images, animations, chrono), les modèles généraux, les sources de données | La base des deux autres ; plus léger que l'input HTML et sans le démarrage de CEF sous Windows (Phase 4, ⏸) |
| **8B** | **Équipes et match** : effectifs domicile / visiteur, score, période, chrono de match, exclusions ; une dizaine de modèles sport | Demandé par le mainteneur (Q4) : ce que la partenaire fait à chaque match, simplement |
| **8C** | **Contrôleur web** (tablette, téléphone) : Raccourcis, Mélangeur, Titres, Match, Tally | S'appuie sur 8A et 8B ; le score se change aussi depuis le téléphone (Q6) |

### 8A — Titres natifs

**Ce que décrit la référence** (résumé dans nos mots) : un input « Titre » a des champs
nommés (textes, images, couleurs). L'opératrice les modifie en direct ou garde des jeux de
textes (préréglages). Le titre a des animations d'entrée et de sortie, jouées quand il entre
ou sort d'un overlay. Il peut avoir un compte à rebours (durée, format, à l'envers), un
bandeau défilant, et des champs remplis par une source de données (CSV, tableur, Google
Sheets, JSON, XML, RSS, texte), avec la ligne choisie à la main ou en avance automatique.

**Ce que fait VMA** :
- **Input « Titre »** (`InputSpec::Title`), avec du **canal alpha** : en overlay 1–4 comme
  un input HTML, ou plein cadre au Program.
- **Modèle** : un fichier JSON propre à VMA (format versionné, ADR 0021) qui décrit des
  formes, des textes, des images, leurs champs et leurs animations. Les modèles sont fournis
  avec VMA ; en écrire un à la main est possible et documenté. **Pas d'éditeur graphique dans
  la Phase 8** : il viendra plus tard, avec la conception assistée par IA (Q8).
- **Modèles généraux fournis**, réglables (couleurs, police, taille, position, logo) :
  bandeau (Nom + Fonction), titre (une ou deux lignes), chrono / compte à rebours, bandeau
  défilant, lieu et date, logo seul (« bug » d'angle). Les modèles sport sont en 8B.
- **Champs** : textes, images (PNG / JPEG, visibles ou non), couleurs, nombres. Chacun a un
  **nom** (« Nom », « Score1 »…) et un **numéro**, comme le demandent les fonctions compat
  (`SelectedName` / `SelectedIndex`).
- **Édition** : dans les réglages de l'input, chaque champ ; « En direct » coché, chaque
  frappe va à l'antenne ; décoché, « Mettre à jour » envoie tout d'un coup. **Préréglages** :
  enregistrer, rappeler, suivant / précédent ; import / export CSV.
- **Animations** : entrée et sortie (fondu, glissé d'un côté, volet), durée réglable, jouées
  à l'entrée et à la sortie d'un overlay, ou par `TitleBeginAnimation` (`TransitionIn` /
  `TransitionOut`). Calculées dans le shader à partir de l'index d'image : rien à préparer
  par image, le rendu reste sans allocation.
- **Chrono** : durée, sens (décompte ou montée), format (`mm:ss`, `m:ss.d`, `hh:mm:ss`), arrêt
  à zéro ; daté sur l'horloge maître (index d'image *n*), jamais sur l'heure murale.
- **Sources de données** (Q5 : toutes) : **CSV**, **JSON** (tableau d'objets), **texte**
  (une ligne par rangée), **tableur** (XLSX, XLS, ODS : `calamine`), **XML** et **RSS**
  (`quick-xml`, chemin simple vers les éléments), **Google Sheets** (feuille partagée en
  lecture : lue en CSV par son lien d'export, sans clé d'API), et ces mêmes formats par une
  **adresse http(s)**. Fichiers relus quand ils changent, adresses relues toutes les *n* s
  (réglable, 10 s par défaut), sur un thread à part (`vma-data`), jamais sur le rendu ni sur
  `vma-control`. Un champ est lié à une colonne ; la ligne est choisie à la main, suivante /
  précédente, en avance automatique toutes les *n* s, en boucle. Une source illisible ou
  injoignable garde la dernière valeur lue et le signale (« source illisible : … »).
- **Polices** : celles fournies avec VMA (licences ouvertes : Ubuntu, déjà embarquée, et deux
  ou trois autres, OFL ou Apache-2.0, dont une condensée pour les noms et une à chiffres
  larges pour les scores, choisies dans l'ADR 0021), ou un fichier `.ttf` / `.otf` choisi
  par l'opératrice et gardé avec le projet (comme les médias).
- **Raccourcis** : les fonctions de titres lisent un champ (`SelectedName`) ; l'éditeur de
  raccourcis gagne le paramètre « Champ » (`Shortcut.selected`, facultatif).

### 8B — Équipes et match

Ce que la partenaire fait à chaque match, en quelques gestes (Q4, Q6) :
- **Équipes** : **Domicile** et **Visiteur**, chacune avec son nom, son nom court (3 lettres),
  ses deux couleurs, son logo, et son **effectif** : numéro, prénom, nom, poste (facultatif),
  photo (facultative). Saisie dans une fenêtre « Équipes » (un tableau qu'on remplit ou
  qu'on colle depuis un tableur), import / export CSV, ou une source de données (8A). Les
  équipes sont gardées dans le projet ; une équipe peut être enregistrée à part et rechargée
  pour le match suivant.
- **Match** : score de chaque équipe, période (1ʳᵉ mi-temps, 2ᵉ, prolongations…), **chrono de
  match** (départ, arrêt, correction à la seconde, sens), temps morts, **exclusions** (2 min
  au handball : numéro du joueur, chrono propre à chaque exclusion, retiré à la fin). Un seul
  état du match, que **tous les modèles sport lisent** : changer le score à un endroit le
  change partout.
- **Gestes simples** : dans une fenêtre « Match », toujours accessible, de grands boutons
  **+1 / −1** par équipe, départ / arrêt du chrono, période suivante, « Exclusion » (choisir
  le joueur dans l'effectif), « Temps mort ». Les mêmes gestes en raccourcis (clavier,
  Stream Deck par Companion) et dans la page Match du contrôleur web (téléphone).
- **Fonctions propres à VMA** (Q6 : le plus simple), dans le catalogue des raccourcis et dans
  l'API compat (Companion peut les appeler par une requête HTTP, ce qui suffit au Stream
  Deck) : `ScoreAdjust` (`SelectedName` = `Home` ou `Away`, `Value` = +1 par défaut, ou −1,
  +2…), `ScoreSet`, `MatchClockStart` / `Stop` / `StartStop` / `Adjust` (`Value` en
  secondes), `MatchPeriodNext`, `MatchTimeout` (`Home` / `Away`), `MatchSuspension`
  (`SelectedName` = équipe, `Value` = numéro du joueur), et, pour les titres en général,
  `AdjustTitleNumber`. Marquées « propres à VMA » dans le catalogue (Companion ne les
  connaît pas par leur nom, mais les envoie par l'action « requête HTTP »).
- **Modèles sport fournis** (une dizaine ou plus, Q4), tous liés aux équipes et au match :
  1. **Score** compact d'angle (noms courts, couleurs, score, chrono, période) ;
  2. **Score** large (bandeau haut, logos) ;
  3. **Présentation du match** (plein écran : logos, noms, lieu, date, heure) ;
  4. **Composition** d'une équipe (plein écran : numéros et noms de l'effectif) ;
  5. **Joueur** (bandeau : numéro, nom, poste, couleur de l'équipe, photo facultative),
     choisi dans l'effectif d'un clic ;
  6. **But** (numéro et nom du buteur, nouveau score) ;
  7. **Exclusion 2 min** (joueur, chrono de l'exclusion) et la liste des exclusions en cours
     sous le score ;
  8. **Temps mort** (équipe, durée) ;
  9. **Mi-temps / Score final** (plein écran : score, buteurs facultatifs) ;
  10. **Arbitres / officiels** (bandeau) ;
  11. **Changement** (joueur qui entre, joueur qui sort) ;
  12. **Statistique** (deux équipes face à face : tirs, arrêts… valeurs saisies ou d'une source).
- **Sports** : le handball d'abord (périodes de 30 min, exclusions de 2 min, temps morts) ;
  les réglages (durée des périodes, nombre de périodes, sens du chrono, exclusions oui / non)
  servent aux autres sports (football, basket, volley sans chrono…).

### 8C — Contrôleur web

**Ce que décrit la référence** (résumé) : une page servie par le logiciel, pour tablettes et
téléphones du réseau local ; des pages Raccourcis (boutons avec titre, description, couleur,
image ou vignette), Mélangeur, Tally, Éditeur de titres. Mot de passe facultatif, accès
limité au réseau local par défaut.

**Ce que fait VMA** :
- **Servi par VMA**, sur le runtime de l'API (ADR 0012), sur **son propre port** (8092,
  réglable). **Technique** (Q2 : simple, pro, performant) : une page embarquée dans le
  binaire comme celle des invités, en HTML, CSS et JavaScript modernes **sans framework ni
  outil de construction** : rien à télécharger ni à construire (le build reste
  `cargo build`), une page légère qui s'ouvre vite sur une tablette d'entrée de gamme, une
  seule connexion WebSocket qui ne reçoit que ce qui change.
- **Pages** (Q7) :
  - **Raccourcis** : grille de boutons, ceux des raccourcis marqués « Montrer dans le
    contrôleur web », avec un **titre**, une **couleur** et, au choix, la **vignette** de
    l'input visé (champs facultatifs ajoutés à `Shortcut`) ;
  - **Mélangeur** : Preview et Program en vignettes, la grille des inputs (Preview d'un
    appui), Cut, les quatre transitions, Quick Play, FTB, overlays 1–4, enregistrement et
    stream ;
  - **Match** : les gestes de la fenêtre Match (score ±1, chrono, période, exclusions, temps
    morts), en très grands boutons pour le téléphone ;
  - **Titres** : les inputs Titre, leurs champs, « Mettre à jour », « Revenir », les
    préréglages, le joueur à montrer choisi dans l'effectif ;
  - **Tally** : choisir un input ; l'écran entier passe au rouge (Program), au vert
    (Preview) ou au noir.
- **Images** : les vignettes de 320×180 que la 7C produit déjà (`PluginFrames`, relues hors
  du rendu), codées en **JPEG** sur un thread de l'API, envoyées par WebSocket (5 / s par
  page au plus) ; aucune relecture GPU quand aucune page ne les demande.
- **Commandes** : la page envoie des **appels compat** (le même vocabulaire que les
  raccourcis et Companion), changés en `Command` par `compat::resolve`. Au journal, la source
  `Web` (nouvelle) ; le garde-fou des automates les compte comme gestes de l'opératrice.
- **Accès** (Q3, la recommandation) : fermé tant qu'il n'est pas ouvert dans Réglages →
  Contrôleur web ; ouvert, il écoute sur le réseau local et demande un **lien** (jeton
  aléatoire de 128 bits) montré en **QR code** : on le scanne, la tablette garde un cookie de
  session ; « Nouveau lien » déconnecte toutes les tablettes ; mot de passe en plus,
  facultatif ; HTTP sur le réseau local, HTTPS (certificat des invités) en option.
- **Sur tablette et téléphone** : grands boutons (48 px au moins), disposition qui suit la
  largeur, rien qui demande un survol ; Safari (iPad, iPhone) et Chrome (Android).

### Hors Phase 8
Éditeur graphique de modèles et **conception des overlays assistée par IA** (Q8 : plus tard,
ensemble) ; polices du système ; texte de droite à gauche et écritures complexes (la Phase 8
dessine le latin, accents compris) ; Zoom Chat ; pages du contrôleur pour le son, le replay et
les PTZ (les raccourcis les couvrent) ; voir le flux dans la page ; dessin sur l'image ; accès
depuis Internet ; statistiques de match calculées (8B les montre, ne les calcule pas).

## 2. Architecture

```
 vma-data (thread) : fichiers / adresses ─► lignes ─► Command (valeurs des champs)
                                                         │
            vma-control (State : titres, champs, préréglages, équipes, match, chronos)
                 │ plan (seqlock)                         ▲ Command (Ui / Api / Web)
                 ▼                                        │
 vma-titles ──► mise en page ──► atlas de glyphes ──► rendu : quads de texte + formes
 (thread)       (quand un champ change)  (texture)      + images + animation (uniforms, n)
                                                          │
                                                   calque Rgba16Float à alpha prémultiplié
                                                   → overlays 1–4 / Program (Mixer)

 vma-api (tokio) : /controle (page) ── WebSocket ── appels compat → compat::resolve
                   images : PluginFrames ─► JPEG (thread de l'API) ─► WebSocket
```

- **Texte** : mise en page et rastérisation sur `vma-titles` (ADR 0014), jamais sur le rendu
  ni sur `vma-control`. Glyphes dans un **atlas** par police et taille ; un texte devient une
  liste de quads, publiée par version. Chiffres rastérisés d'avance : un chrono change à
  chaque image sans rien rastériser.
- **Formes** (rectangles, arrondis, dégradés, contours) dans le shader ; **images** (logos,
  photos) décodées hors du rendu, chargées une fois dans des textures.
- **Couleur** (ADR 0005) : R'G'B' Rec.709, couverture des glyphes en alpha prémultiplié,
  calque `Rgba16Float` comme les autres.
- **État** : titres, champs, préréglages, équipes, match (score, période, chronos datés en
  index d'image *n*, exclusions) dans `State` : journal, rejeu, projet. Les valeurs des
  chronos se calculent depuis *n* : un rejeu redonne les mêmes images.
- **Sources** : `vma-data` lit, compare et n'envoie au moteur que les valeurs qui changent
  (commandes journalisées : le rejeu n'a pas besoin des fichiers).
- **Contrôleur web** : `vma_api::web` (axum, comme `guests`) ; aucun verrou partagé avec le
  rendu.

## 3. Critères d'acceptation

| # | Critère | Preuve |
|---|---|---|
| H1 | Chaque modèle fourni (8A et 8B), rendu en 1080p, est identique à son image de référence (texte accentué, logo, alpha) | golden frames |
| H2 | Un champ changé (`SetText`) apparaît à l'antenne sous **2 images** ; le rendu reste sans allocation et sans attente | test moteur |
| H3 | Animation d'entrée et de sortie à l'entrée et à la sortie d'un overlay, durée réglée, images identiques au rejeu | golden frames, rejeu du journal |
| H4 | Chronos (titre, match, exclusions) : sur 10 min simulées à 50p et à 59,94p, valeur affichée = *n* au dixième près ; départ, arrêt, correction, remise à zéro | test moteur |
| H5 | Fonctions compat des titres (`SetText`, `SetTextColour`, `SetColor`, `SetImage`, `SetTextVisible*`, `SetImageVisible*`, `SetCountdown`, `StartCountdown`, `PauseCountdown`, `StopCountdown`, `AdjustCountdown`, `ChangeCountdown`, `SelectTitlePreset`, `Next/PreviousTitlePreset`, `TitleBeginAnimation`, `DataSourceNextRow` / `PreviousRow` / `SelectRow`) → commandes ; le XML montre les champs ; dans le catalogue | tests `vma-api` |
| H6 | Sources : CSV, JSON, texte, XLSX / XLS / ODS, XML, RSS, Google Sheets (lien d'export) et adresses http(s) : le champ lié suit la ligne choisie, l'avance automatique, la boucle ; un fichier changé est relu ; une source illisible ou injoignable garde la dernière valeur, est signalée, ne fait jamais tomber VMA | tests (serveur HTTP local pour les adresses) |
| H7 | Préréglages : enregistrer, rappeler, suivant / précédent, import / export CSV ; gardés dans le projet | tests |
| H8 | Équipes : saisie, collage depuis un tableur, import / export CSV, enregistrement à part et rechargement ; gardées dans le projet | tests |
| H9 | Match : +1 / −1, chrono de match, période, temps mort, exclusion (2 min, retirée seule) par la fenêtre Match, un raccourci, l'API compat (`ScoreAdjust`…) et la page Match ; tous les modèles sport montrent le même score | tests |
| H10 | Coût : 4 titres animés en overlay (dont le score avec chrono et 2 exclusions) à 1080p50 tiennent dans le budget de rendu (BRIEF §8) ; temps GPU mesuré | test ignoré sur la machine de dev, chiffres dans la ROADMAP |
| H11 | Contrôleur : fermé par défaut ; sans lien valide, aucune page ni API (401) ; « Nouveau lien » déconnecte les sessions ; mot de passe facultatif | tests `vma-api` |
| H12 | Contrôleur : un appui (raccourci, mélangeur, titre, match) envoie les commandes de l'appel compat, journalisées avec la source `Web` | tests `vma-api` |
| H13 | Contrôleur : images à 5 / s par page ; aucune relecture GPU sans page qui regarde ; 8 pages ouvertes sans image manquée au Program ; page Tally à jour en moins de 200 ms | tests, soak |
| H14 | La page marche dans Chromium sans fenêtre (se connecter par le lien, couper, éditer un titre, +1 au score) ; checklist sur les tablettes et téléphones de la partenaire, et un Stream Deck par Companion | test ignoré + checklist |
| H15 | Soak de 20 min par sous-phase ; le dernier : montage D11, 4 titres en overlay (score avec chrono et exclusions, joueur, bandeau lié à une source en avance automatique), 4 pages du contrôleur qui envoient des appels ; 0 image manquée ou répétée | soaks `--titles-load`, `--match-load`, `--web-load` |

## 4. Plan (une étape = un commit testé ; arrêt pour revue après chaque sous-phase)

**8A — Titres natifs**
1. ADR 0021 (format des modèles, rendu du texte, polices, chrono, sources), à valider.
2. Texte : mise en page, atlas, quads, sur `vma-titles` ; golden d'un texte accentué.
3. Compositor : calque de titre (formes, texte, images, alpha, animations par uniforms) ; H1, H3.
4. Moteur : `InputSpec::Title`, champs, commandes, chrono daté sur *n*, projet ; H2, H4.
5. Modèles généraux fournis, golden de chacun.
6. UI : ajout, édition des champs (en direct ou « Mettre à jour »), préréglages ; H7.
7. API compat et native, XML, catalogue et paramètre « Champ » des raccourcis ; H5.
8. Sources de données : fichiers (CSV, JSON, texte, tableur, XML, RSS), puis adresses
   http(s) et Google Sheets ; H6.
9. Mesure de coût, soak de 20 min, checklist, **revue**.

**8B — Équipes et match**
1. Moteur : équipes, effectifs, match (score, période, chronos, temps morts, exclusions),
   projet, fonctions compat propres à VMA ; H4, H9.
2. UI : fenêtres « Équipes » (saisie, collage, CSV, enregistrer / recharger) et « Match »
   (grands boutons) ; H8, H9.
3. Modèles sport (la dizaine du § 1), golden de chacun ; réglages par sport.
4. Mesure de coût (H10), soak de 20 min, checklist (un vrai match à blanc avec la
   partenaire), **revue**.

**8C — Contrôleur web**
1. ADR 0022 (accès : lien, QR code, session, mot de passe ; transport ; images JPEG ; licence
   de l'encodeur), à valider.
2. Serveur `vma_api::web`, accès et sessions, réglages et QR code ; H11.
3. WebSocket : état, tally, appels compat (source `Web`) ; H12.
4. Images JPEG à la demande ; H13.
5. Pages Mélangeur et Raccourcis (champs d'affichage des raccourcis dans l'éditeur).
6. Pages Match, Titres et Tally.
7. Essai Chromium de bout en bout (H14), outil `--web-load`, soak H15, checklist, **revue**.

## 5. Dépendances prévues
| Crate | Licence | Pour |
|---|---|---|
| `csv` 1.4 | Unlicense OR MIT (MIT retenue) | 8A : CSV |
| `calamine` 0.39 | MIT | 8A : XLSX, XLS, ODS |
| `quick-xml` 0.42 | MIT | 8A : XML, RSS |
| `ureq` 3 (avec `rustls`, déjà là) | MIT OR Apache-2.0 | 8A : adresses http(s), Google Sheets |
| `jpeg-encoder` 0.7 (pur Rust) | (MIT OR Apache-2.0) AND IJG | 8C : images du contrôleur. IJG est permissive mais demande une mention (« À propos ») et une exception dans `deny.toml` : à trancher dans l'ADR 0022 (autre choix : l'encodeur JPEG de la crate `image`, plus lourde) |
| polices fournies (deux ou trois, à choisir dans l'ADR 0021) | OFL 1.1 ou Apache-2.0 | 8A |

`skrifa`, `ab_glyph_rasterizer`, `axum`, `serde_json`, `qrcode`, `getrandom`, un décodeur
PNG / JPEG (celui des inputs images) sont déjà là. Chaque ajout passe par `cargo deny` et
est noté dans `Cargo.toml` ; le MSRV (1.95) couvre leurs versions.

## 6. Risques
- **Texte** : sans moteur de mise en forme (*shaping*), pas de ligatures ni d'écritures
  complexes ; le crénage simple est lu dans la police. Suffisant pour le français et les noms
  latins.
- **Coût GPU** des titres animés à côté des overlays HTML : mesuré (H10) avant chaque revue.
- **Sources réseau** : une adresse lente ne doit rien retenir (thread à part, délai
  maximal, dernière valeur gardée) ; Google Sheets change parfois ses liens d'export : la
  checklist le vérifie.
- **Sécurité du contrôleur** : n'importe qui sur le réseau avec le lien pilote l'émission ;
  d'où fermé par défaut, lien révocable, mot de passe en option, HTTPS en option.
- **Safari sur iPad / iPhone** : mise en page à vérifier sur les appareils de la partenaire.
- **Companion** : le module envoie `SetText` avec `SelectedName` (noms de champs à vérifier
  sur son trafic) ; les fonctions propres à VMA passent par une requête HTTP.
- **Taille de la phase** : trois sous-phases ; chacune peut être livrée et revue seule.

## 7. Décisions (2026-12-02, mainteneur)
Moteur de titres natif : oui. Contrôleur web : oui. Nom VMA ; macOS et préparation d'une
version à la fin. Réponses aux questions ci-dessous.

## 8. Questions posées au mainteneur et réponses (2026-12-02)
- **Q1 — Ordre.** Titres puis contrôleur web : **oui** (les équipes et le match s'insèrent
  entre les deux : 8B).
- **Q2 — Technique de la page web.** « Le mieux possible, simple, pro et performant » :
  HTML, CSS et JavaScript modernes embarqués, sans framework ni outil de construction (§ 1,
  8C).
- **Q3 — Accès au contrôleur.** La recommandation : fermé par défaut, lien en QR code,
  « Nouveau lien », mot de passe facultatif, HTTP sur le réseau local, HTTPS en option.
- **Q4 — Titres.** Une dizaine de modèles tout faits ou plus, dont domicile / visiteur, un
  système simple pour saisir les joueurs de chaque équipe, changer le score simplement :
  sous-phase **8B** (12 modèles sport) en plus des modèles généraux de 8A.
- **Q5 — Sources de données.** **Toutes si possible** : CSV, JSON, texte, tableur, XML, RSS,
  Google Sheets, adresses http(s) (Zoom Chat exclu : propre à un autre logiciel).
- **Q6 — Score.** Le plus simple, avec raccourci par Stream Deck ou par téléphone : fenêtre
  Match à grands boutons, fonctions propres à VMA (`ScoreAdjust`…) dans les raccourcis et
  l'API compat (Stream Deck par la requête HTTP de Companion), page Match du contrôleur web.
- **Q7 — Pages du contrôleur.** La recommandation, plus la page Match : Raccourcis,
  Mélangeur, Match, Titres, Tally.
- **Q8 — IA.** Pour concevoir le design des overlays : **plus tard**, avec l'éditeur
  graphique.
