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
match s'écrivent de même avec un préfixe : `{home.name}`, `{away.score}`, `{match.period}`,
`{team.…}`, `{player.…}`, `{data.…}` (Phase 8B). Un nom inconnu fait refuser le modèle.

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
commandes du titre. `format` : `mm:ss`, `m:ss`, `mm:ss.d`, `m:ss.d`, `hh:mm:ss`, `h:mm:ss`.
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
