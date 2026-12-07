# Modèles de titres : le format `vma-titre`

Référence pour écrire un modèle de titre à la main (Phase 8A, [ADR 0021](../adr/0021-titres-natifs.md)).
Les modèles fournis avec VMA sont écrits ainsi ; leurs fichiers sont dans
`crates/titles/templates/` et servent d'exemples.

## Le fichier

Un objet JSON, en UTF-8 :

```json
{
  "format": "vma-titre",
  "version": 1,
  "name": "Bandeau",
  "category": "general",
  "canvas": [1920, 1080],
  "fields": [ … ],
  "elements": [ … ],
  "animations": { "in": [ … ], "out": [ … ] }
}
```

| Clé | | |
|---|---|---|
| `format` | obligatoire | toujours `"vma-titre"` |
| `version` | obligatoire | `1` ; un modèle d'une version plus récente est refusé |
| `name` | obligatoire | le nom montré dans VMA |
| `category` | facultatif | `general`, `sport`… |
| `canvas` | facultatif | la taille dans laquelle les boîtes sont données (`[1920, 1080]` par défaut) ; tout est mis à l'échelle de la résolution maître, le texte est dessiné à sa taille finale |
| `fields` | facultatif | les champs que l'opératrice, l'API et les sources de données changent |
| `elements` | obligatoire | ce qui est dessiné, du fond vers l'avant |
| `animations` | facultatif | l'entrée et la sortie |

Une clé inconnue (une faute de frappe) fait refuser le modèle, avec la raison : rien n'est
ignoré en silence. Limites : 256 éléments, 64 champs, 16 groupes, 32 chronos, 4 bandeaux
défilants, textes de 4 Kio, fichier de 1 Mio.

## Les champs

```json
{"name": "Nom", "kind": "text", "default": "Prénom Nom"}
```

- `name` : lettres, chiffres et `_` (l'API compat l'appelle `Nom.Text`) ; deux champs ne
  peuvent pas avoir le même nom, majuscules ou non.
- `kind` : `text`, `image` (chemin d'un PNG ou d'un JPEG), `colour`, `number`.
- `default` : la valeur tant que personne ne l'a changée ; elle peut citer les données du
  match (`{player.name}`, Phase 8B).

## Les valeurs

Partout où un élément prend une valeur (texte, couleur, image, police), on écrit du texte où
les **champs sont entre accolades** : `"{Nom}"`, `"{Fonction} · {Lieu}"`. Les données du
match s'écrivent de même avec un préfixe (Phase 8B, liste plus bas) : `{home.name}`,
`{away.score}`, `{match.period}`, `{team.…}`, `{player.…}`, `{player2.…}`. Un nom inconnu
fait refuser le modèle.

### Les données du match (Phase 8B)

Une seule équipe domicile (`home`), une seule visiteur (`away`), un seul match : tous les
modèles lisent les mêmes valeurs, changer le score à un endroit le change partout.

| Nom | Valeur |
|---|---|
| `home.name`, `home.short`, `home.coach` | nom, nom court (3 lettres), entraîneur |
| `home.colour`, `home.colour2`, `home.logo` | couleur principale, couleur du texte posé dessus, logo |
| `home.score`, `home.scorers` | score ; buteurs « Faure (3) · Martin » |
| `home.timeouts`, `home.timeouts_left` | temps morts pris, restants |
| `home.suspensions` | exclusions en cours |
| `home.suspension1.number` … `.name`, `.last` | la 1re exclusion en cours (à finir la première), jusqu'à 6 ; vide sinon |
| `home.player1.number` … `.name`, `.first`, `.last`, `.position`, `.photo` | 1er joueur de l'effectif, jusqu'à 30 ; vide sinon |
| `away.…` | les mêmes pour l'équipe visiteur |
| `team.…` | les mêmes pour l'équipe dont parle le titre (réglages du titre) |
| `player.number`, `.name`, `.first`, `.last`, `.position`, `.photo`, `.goals`, `.suspended` | le joueur dont parle le titre (`.team.…` : son équipe) |
| `player2.…` | le second joueur (un changement : celui qui sort) |
| `match.period`, `match.period_short`, `match.period_number` | « 2e mi-temps », « MT2 », « 2 » |
| `match.competition`, `match.venue`, `match.date`, `match.time`, `match.officials`, `match.sport` | présentation du match |
| `match.timeout` | « 1 » pendant un temps mort, vide sinon |
| `match.timeout_team`, `match.timeout_short`, `match.timeout_colour`, `match.timeout_logo` | l'équipe en temps mort |

Couleurs : `#RRGGBB` ou `#RRGGBBAA` (l'alpha en dernier : `#14161CE6` est presque opaque).

Polices fournies : `Barlow`, `Barlow SemiBold`, `Barlow Bold`, `Barlow Condensed SemiBold`,
`Barlow Condensed Bold`, `Ubuntu Light`. Une police inconnue est remplacée par
`Barlow SemiBold`.

## Les éléments

Chaque élément a une **boîte** `"box": [x, y, largeur, hauteur]` dans le canevas et un
**groupe** facultatif (`"group": "texte"`) : les animations s'appliquent par groupe.

### `rect` : un rectangle

```json
{"rect": {"box": [96, 846, 820, 104], "radius": 10, "fill": "{Couleur}",
          "fill2": "#78101A", "gradient": "down", "outline": "#FFFFFF", "outline_width": 3}}
```

`radius` arrondit les coins ; `fill2` et `gradient` (`down` ou `right`) font un dégradé ;
`outline` et `outline_width` un contour.

### `text` : un texte

```json
{"text": {"box": [128, 852, 760, 92], "value": "{Nom}", "font": "Barlow Condensed Bold",
          "size": 68, "colour": "#FFFFFF", "align": "left", "valign": "middle",
          "fit": "shrink", "uppercase": true}}
```

- `size` : en pixels du canevas.
- `align` : `left`, `center`, `right` ; `valign` : `top`, `middle`, `bottom`.
- `fit`, quand le texte est trop long : `shrink` (par défaut) le réduit jusqu'à la moitié de
  sa taille puis le coupe avec « … » ; `clip` le coupe au bord ; `wrap` va à la ligne
  (`max_lines`, 2 par défaut).
- `uppercase` : en majuscules (accentuées).

### `image` : une image

```json
{"image": {"box": [1644, 54, 180, 180], "value": "{Logo}", "fit": "contain"}}
```

`fit` : `contain` (entière dans la boîte, centrée), `cover` (remplit la boîte, coupée),
`stretch` (déformée). Une valeur vide ne dessine rien ; un fichier illisible est signalé
sans faire tomber le titre.

### `clock` : un chrono

```json
{"clock": {"box": [1484, 98, 340, 96], "clock": 0, "format": "mm:ss",
           "font": "Barlow Bold", "size": 80, "align": "center"}}
```

`clock` : lequel des 32 chronos du titre (0 à 31), que l'on règle, part, s'arrête par les
commandes du titre. `of` (Phase 8B) montre un chrono du match à la place : `match` (le
chrono du match), `timeout` (le temps mort en cours), `home_suspension` / `away_suspension`
(une exclusion de l'équipe, `clock` : 0 pour celle qui finit la première, jusqu'à 5),
`player_suspension` (l'exclusion du joueur du titre). `format` : `mm:ss`, `m:ss`, `mm:ss.d`, `m:ss.d`, `hh:mm:ss`, `h:mm:ss`.
Les chiffres ont tous la même largeur : le chrono ne danse pas.

### `ticker` : un bandeau défilant

```json
{"ticker": {"box": [256, 990, 1664, 60], "value": "{Texte}", "font": "Barlow SemiBold",
            "size": 34, "speed": 150, "gap": 160, "separator": "   •   "}}
```

Le texte entre par le bord droit de sa boîte et va vers la gauche, sans fin ; il n'est
visible que dans sa boîte. `speed` : pixels du canevas par seconde (150 par défaut) ; `gap` :
l'espace avant qu'il recommence (160) ; les lignes du texte sont mises bout à bout,
séparées par `separator`. Il repart du bord droit à chaque animation d'entrée.

### Un élément sous condition : `if`

Tout élément peut porter `"if": "{home.suspension1.number}"` : il n'est dessiné que si cette
valeur, une fois remplie, n'est pas vide (une exclusion, un temps mort, une photo, un
entraîneur…).

## Les animations

```json
"animations": {
  "in": [
    {"group": "fond", "kind": "wipe", "from": "left", "ms": 350},
    {"group": "texte", "kind": "fade", "ms": 250, "delay_ms": 200},
    {"group": "texte", "kind": "slide", "from": "left", "ms": 300, "delay_ms": 200, "distance": 40}
  ],
  "out": [{"group": "*", "kind": "fade", "ms": 250}]
}
```

- `group` : un groupe des éléments, ou `*` pour tous.
- `kind` : `fade` (fondu), `slide` (glissé depuis `from` sur `distance` pixels du canevas,
  100 par défaut), `wipe` (volet depuis `from`). `from` : `left`, `right`, `top`, `bottom`.
- `ms`, `delay_ms` : durée et délai, 10 s au plus ; la courbe ralentit en fin de mouvement.
- Plusieurs animations d'un même groupe se combinent (un fondu et un glissé).

## Les modèles fournis

| Nom | Champs |
|---|---|
| `bandeau` | Nom, Fonction, Couleur, Couleur2, CouleurTexte, Police |
| `titre` | Titre, SousTitre, Couleur, Accent, CouleurTexte, Police |
| `chrono` | Titre, Couleur, Accent, CouleurTexte ; chrono 0 |
| `defilant` | Titre, Texte, Couleur, Accent, CouleurTexte, Police |
| `lieu-date` | Lieu, Date, Couleur, Accent, CouleurTexte, Police |
| `logo` | Logo |

Modèles sport (Phase 8B, menu « Ajouter → Titre → Sport »), tous liés aux équipes et au
match ; leurs champs ont pour défaut des données du match, qu'on peut remplacer :

| Nom | Ce qu'il montre | Champs |
|---|---|---|
| `score` | score d'angle : noms courts, couleurs, scores, chrono, période ; exclusions (2 par équipe) et temps mort dessous | Fond, Accent, TempsMort |
| `score-large` | bandeau haut : logos, noms, score, période et chrono | Fond, Accent |
| `presentation` | plein écran : compétition, logos, noms, lieu, date, heure | Titre, Ligne1, Ligne2, Contre, Fond, Accent |
| `composition` | plein écran : effectif de l'équipe du titre (16), entraîneur | Titre, Entraineur, Fond |
| `joueur` | bandeau : numéro, nom, poste, couleurs de l'équipe, photo | Infos, Fond |
| `but` | buteur (s'il est choisi) et nouveau score | Titre, Fond |
| `exclusion` | joueur exclu et le chrono de son exclusion | Titre, Couleur, Fond |
| `temps-mort` | équipe en temps mort, son logo, le chrono du temps mort | Titre, Accent, Fond |
| `mi-temps` | plein écran : score, logos, buteurs | Titre (« Mi-temps », « Score final »), Accent, Fond |
| `arbitres` | bandeau : arbitres et officiels | Titre, Noms, Accent, Fond |
| `changement` | joueur qui entre, joueur qui sort | Entre, Sort, Fond |
| `statistique` | deux équipes face à face, 4 lignes saisies ou d'une source | Titre, Stat1Nom… Stat4Vis, Fond |
