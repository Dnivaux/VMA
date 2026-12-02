# ADR 0021 — Titres natifs : modèles, texte, rendu, chronos, sources de données

- **Statut** : **accepté** le 2026-12-02 (le mainteneur a retenu les recommandations des
  questions A–C : polices Ubuntu et Barlow, dossier `Documents/VMA/Titres`, noms réduits
  puis coupés)
- **Date** : 2026-12-02
- **Contexte** : [`phase-8.md`](../specs/phase-8.md) (8A et 8B, critères H1–H10) ; ADR 0003
  (état, commandes, `vma-control`), ADR 0005 (couleur), ADR 0009 (input HTML), ADR 0014
  (titres de la MultiView, thread `vma-titles`), ADR 0020 (images pour les automates)

## Constat
Ce qui existe déjà et que les titres réutilisent :
- **Calques** : le `Mixer` compose Program et overlays 1–4 dans des calques `Rgba16Float` à
  alpha prémultiplié (`Keys`). Un input avec alpha (HTML, images PNG, vidéos avec alpha) se
  pose en overlay sans rien de plus.
- **Texte** : la MultiView rastérise ses titres sur un thread à part (`vma-titles`) avec
  `skrifa` (contours) et `ab_glyph_rasterizer` (couverture), police Ubuntu embarquée ; le
  rendu copie la texture quand sa version change.
- **Dans le binaire, par egui** : `harfrust` 0.12 (MIT), moteur de mise en forme du texte
  (portage de HarfBuzz : crénage, ligatures) ; `image` 0.25 avec `png` et `zune-jpeg`
  (décodage PNG / JPEG, encodeur JPEG), par `arboard` (presse-papiers). Les utiliser
  n'ajoute rien au binaire.
- **Horloge** : tout ce qui bouge à l'antenne est daté par l'index d'image *n* ; le plan du
  rendu est publié par seqlock, le rendu ne s'alloue rien.

## Décisions

### 1. Un input « Titre », son état dans `State`
- `InputSpec::Title { template: TemplateRef }` : un modèle **fourni** (`Builtin("score")`) ou
  un **fichier** (chemin gardé en absolu et relatif au projet, comme les médias).
- `State` garde pour chaque titre : la valeur de chaque champ, le préréglage choisi, la liste
  des préréglages, le mode « En direct », ses chronos, sa liaison à une source. Pour le
  match (8B) : `State::teams` (domicile, visiteur, effectifs) et `State::match_state`
  (score, période, chrono de match, temps morts, exclusions). Tout passe par des `Command`
  journalisées : rejeu, projet, API, raccourcis.
- Commandes (noms internes, détaillés dans `commands.md` à l'étape 4) : `SetTitleFields`
  (plusieurs champs d'un coup : « Mettre à jour », une ligne de source), `SetTitleLive`,
  `SaveTitlePreset` / `SelectTitlePreset` / `RemoveTitlePreset`, `TitleClock` (régler,
  partir, arrêter, corriger), `TitleAnimate` (`In` / `Out`), `SetTitleSource` ; en 8B
  `SetTeam`, `SetRoster`, `Score`, `MatchClock`, `MatchPeriod`, `MatchTimeout`,
  `MatchSuspension`.

### 2. Le format des modèles (JSON versionné)
Un modèle est un objet JSON :
```json
{
  "format": "vma-titre", "version": 1,
  "name": "Joueur", "category": "sport",
  "canvas": [1920, 1080],
  "fields": [
    {"name": "Numero", "kind": "text", "default": "{player.number}"},
    {"name": "Nom", "kind": "text", "default": "{player.name}"},
    {"name": "Couleur", "kind": "colour", "default": "{team.colour1}"},
    {"name": "Photo", "kind": "image", "default": "{player.photo}"}
  ],
  "elements": [
    {"rect": {"box": [120, 860, 900, 110], "radius": 12, "fill": "{Couleur}",
              "group": "fond"}},
    {"text": {"box": [150, 870, 120, 90], "value": "{Numero}", "font": "Barlow Condensed Bold",
              "size": 72, "colour": "#FFFFFF", "align": "center", "group": "texte"}},
    {"text": {"box": [290, 880, 700, 70], "value": "{Nom}", "font": "Barlow SemiBold",
              "size": 54, "fit": "shrink", "uppercase": true, "group": "texte"}},
    {"image": {"box": [960, 760, 200, 210], "value": "{Photo}", "fit": "cover",
               "group": "texte"}},
    {"clock": {"box": [...], "clock": "match", "format": "mm:ss", "font": "...", "size": 48}}
  ],
  "animations": {
    "in":  [{"group": "fond", "kind": "wipe", "from": "left", "ms": 300},
            {"group": "texte", "kind": "fade", "ms": 250, "delay_ms": 150}],
    "out": [{"group": "*", "kind": "fade", "ms": 250}]
  }
}
```
- **Coordonnées** dans le canevas de référence (1920×1080), mises à l'échelle de la
  résolution maître (720p, 4K) ; le texte est rastérisé à la taille finale en pixels (net à
  toutes les résolutions).
- **Éléments** : `rect` (arrondi, couleur ou dégradé linéaire à deux couleurs, contour),
  `text` (police, taille, couleur, alignement, `fit` : `shrink` réduit jusqu'à 50 % puis
  coupe avec « … », `clip`, `wrap` avec un nombre de lignes maximal ; majuscules), `image`
  (`contain`, `cover`, `stretch`), `clock` (un chrono du titre, `match`, ou une exclusion
  `suspension:1`…), `ticker` (texte qui défile, vitesse en pixels par seconde), `repeat`
  (une liste : les joueurs d'un effectif pour la composition, les exclusions en cours).
- **Valeurs** : du texte avec des **champs entre accolades** : `{Nom}` (un champ du titre),
  `{home.name}`, `{away.score}`, `{match.period}`, `{player.number}`… (les données du match,
  8B). Un champ a une valeur par défaut qui peut elle-même renvoyer aux données du match :
  le modèle « Joueur » se remplit seul quand on choisit un joueur, et chaque champ reste
  modifiable à la main.
- **Animations** : par groupe d'éléments, `fade`, `slide` (depuis un côté, distance), `wipe`
  (volet depuis un côté), avec durée, délai et courbe (`ease-out` par défaut).
- **Champs** visibles par les fonctions compat par leur nom (`SelectedName=Nom.Text`, le
  suffixe `.Text` / `.Source` étant accepté et ignoré) et leur rang (`SelectedIndex`).
- **Validation au chargement** : un modèle mal formé est refusé avec la raison (élément,
  champ inconnu) ; jamais de panique ; limites (256 éléments, 64 champs, textes de 4 Kio).
- Les modèles fournis sont dans le binaire (`include_str!`) ; ceux de l'opératrice dans un
  dossier « Titres » (question B), listés dans « Ajouter → Titre ».

### 3. Le texte
- **Mise en forme** par `harfrust` (crénage, ligatures latines), **contours** par `skrifa`,
  **couverture** par `ab_glyph_rasterizer`, à la taille finale en pixels.
- **Atlas de glyphes** : une texture `R8Unorm` de 2048×2048 partagée par tous les titres,
  rangée par étagères ; une entrée par (police, taille en pixels, glyphe). Pleine : elle est
  reconstruite avec les glyphes en usage (rare : de nouvelles tailles en masse).
- **Où** : sur `vma-titles`, quand un champ, un modèle ou la résolution change. Le résultat
  (les quads de chaque titre, les nouvelles régions de l'atlas) est publié avec un numéro de
  version ; le rendu copie ce qui a changé au début d'un tick (`write_texture`,
  `write_buffer`), comme pour les titres de la MultiView.
- **Chiffres des chronos** rastérisés d'avance (0–9, `:`, `.`, signe) pour chaque police et
  taille de chrono ; leur largeur est celle du chiffre le plus large (les chiffres ne
  dansent pas).

### 4. Le rendu
- Un **calque par titre visible**, dessiné en une passe d'instances (quads) : `Rect` (bords
  arrondis et contour par fonction de distance dans le shader, dégradé), `Glyph` (atlas ×
  couleur), `Image` (atlas `Rgba8Unorm` des logos et photos, réduits à leur taille d'affichage
  sur `vma-titles`), `ClockDigit` (le shader choisit le chiffre dans l'atlas d'après la
  valeur du chrono). Tampon d'instances de capacité fixe par titre (4 096), réécrit
  seulement quand sa version change.
- **Animations** dans le shader : chaque instance porte son groupe ; un tampon d'uniforms
  donne par groupe la progression, calculée depuis *n* et l'image de départ de
  l'animation (opacité, décalage, masque de volet). Rien n'est préparé par image sur le CPU.
- **Chronos** : un tableau d'uniforms (32 chronos au plus par image) donne la valeur de
  chaque chrono en millisecondes, calculée par le rendu depuis *n* et l'état publié dans le
  plan (départ en index d'image, temps cumulé, durée, sens, arrêt à zéro).
- **Couleur** (ADR 0005) : couleurs du modèle en R'G'B' Rec.709 pleine plage, couverture et
  images en alpha prémultiplié, sortie dans le calque `Rgba16Float` du titre ; le `Mixer`
  l'incruste comme tout input avec alpha.
- Rien de tout cela n'alloue sur le thread de rendu : textures et tampons sont créés à
  l'ajout du titre (ou de l'atlas), réécrits en place.

### 5. Polices (question A)
Fournies, dans le binaire, licences ouvertes : **Ubuntu** (déjà là) et la famille **Barlow**
(OFL 1.1 : Regular, SemiBold, Bold, et Condensed SemiBold / Bold, ≈ 100 Kio chacune), lisible
de loin, aux chiffres nets pour les scores. Une police de l'opératrice : un fichier `.ttf` /
`.otf` choisi dans les réglages du titre et gardé dans le projet (chemin absolu et relatif).
Licences des polices dans le dossier Licences du paquet et la fenêtre « À propos ».

### 6. Sources de données
- Un thread **`vma-data`** (dans une crate `vma-data`, pour garder le réseau et les formats
  hors du moteur de titres) lit les sources liées à des titres : **fichiers** (relus quand
  leur date change, vérifiée chaque seconde), **adresses http(s)** (`ureq` avec `rustls`,
  relues toutes les *n* s, délai de 5 s au plus). **Google Sheets** : le lien de partage
  d'une feuille ouverte en lecture est changé en lien d'export CSV (sans clé d'API).
- **Formats** : CSV (`csv`), JSON (tableau d'objets : chaque objet une ligne), texte (une
  ligne par rangée), tableur XLSX / XLS / ODS (`calamine`, une feuille choisie), XML et RSS
  (`quick-xml` : un chemin d'éléments simple comme `rss/channel/item`, chaque élément une
  ligne, ses enfants les colonnes).
- **Lignes** : première ligne = noms de colonnes (option) ; ligne choisie (à la main,
  suivante / précédente, avance automatique toutes les *n* s, en boucle). La ligne choisie et
  l'avance sont dans `State` ; `vma-data` n'envoie au moteur que les valeurs qui changent
  (`SetTitleFields`, source `Data`, nouvelle origine du journal) : le rejeu n'a pas besoin des
  fichiers.
- Une source illisible ou injoignable garde ses dernières valeurs et le dit dans les
  réglages du titre (« source illisible : … ») ; jamais de panique, jamais d'attente ailleurs
  que sur `vma-data`.

### 7. Crates
- **`vma-titles`** (nouvelle) : modèles (serde, validation), mise en forme, atlas, images,
  sans GPU ni réseau ; le compositor dessine ce qu'elle prépare.
- **`vma-data`** (nouvelle) : sources (formats, fichiers, http), sans GPU.
- Dépendances ajoutées : `csv`, `calamine`, `quick-xml`, `ureq` (avec `rustls`, déjà là) ;
  `harfrust`, `image`, `skrifa`, `ab_glyph_rasterizer` sont déjà dans l'arbre. Licences
  notées dans `Cargo.toml`, contrôlées par `cargo deny`.
- **Contrôleur web (8C)** : l'encodeur JPEG de `image`, déjà dans le binaire, remplace
  `jpeg-encoder` (plus d'exception de licence IJG à prévoir).

## Conséquences
- Les titres coûtent un calque `Rgba16Float` et une passe d'instances chacun ; mesurés (H10)
  avant la revue de 8A et de 8B.
- Le format des modèles devient public : il est versionné (champ `version`), et chaque
  changement incompatible demande une migration testée (comme le projet, ADR 0013).
- Un futur éditeur graphique (et la conception assistée par IA, plus tard) produira ce même
  format : rien à changer au moteur.

## Écartés
- **Titres par CEF (HTML)** : ils existent (ADR 0009) et restent pour ce que le HTML fait
  mieux ; mais un processus Chromium par page, son démarrage sous Windows (⏸) et son coût
  ne conviennent pas à des titres de base.
- **Texte en champ de distance (SDF / MSDF)** : utile pour agrandir le texte à la volée ;
  les animations de la Phase 8 ne l'agrandissent pas, et la couverture à la taille exacte est
  plus nette aux petites tailles.
- **Rastériser le chrono à chaque image** : coûteux et alloue ; les chiffres choisis dans le
  shader ne coûtent rien.
- **`fontdb` / polices du système** : liste différente sur chaque machine (le rendu d'un
  projet changerait d'un poste à l'autre) ; plus tard si besoin.
- **`jpeg-encoder`** : licence IJG à part ; l'encodeur de `image` suffit.

## Questions au mainteneur (recommandation en premier)
- **A — Polices fournies.** **Recommandé** : Ubuntu et la famille Barlow (OFL), plus une
  police choisie par fichier. Autre choix : une autre famille ouverte que vous préférez
  (Inter, Oswald, Roboto Condensed…).
- **B — Dossier des modèles de l'opératrice.** **Recommandé** : un dossier « Titres » à côté
  des projets (`Documents/VMA/Titres`), ouvrable depuis « Ajouter → Titre », en plus des
  modèles fournis.
- **C — Noms trop longs.** **Recommandé** : réduits jusqu'à 50 % pour tenir dans leur case,
  puis coupés avec « … » (réglable par élément dans le modèle).
