# Raccourcis clavier configurables (Phase 5, étape 11 ; critère E14)

**Statut** : validée le 2026-12-02 (Q1–Q3 : les recommandations) ; faite le même jour (§ 7).

Le mainteneur a décidé (2026-12-02) de prendre pour base les raccourcis **tels que la
documentation publique de la référence les décrit**, au lieu d'attendre la liste de la
partenaire. Celle-ci pourra recréer ses raccourcis dans VMA comme dans la référence.

## 1. Ce que décrit la référence (documentation publique, lue le 2026-12-02)
Pages du guide (édition 29) : « Keyboard Shortcuts », « How to add a Shortcut », « Local and
Global Shortcuts », « Assigning Multiple Functions to a single Shortcut », « Templates »,
« Controller Options ». Aucune capture ni texte repris ; résumé dans nos mots :
- Réglages → Raccourcis, bouton « Ajouter ». On choisit la touche par « Trouver… », puis on
  appuie dessus.
- Un raccourci, c'est : la **touche**, une **fonction** (liste par catégories : les mêmes
  fonctions que l'API), l'**input** qu'elle vise, une **durée** pour les transitions. On peut
  aussi le lier au **numéro** d'input plutôt qu'à l'input lui-même.
- **Global** (dans les réglages, gardé d'un lancement à l'autre) ou **local** (dans le
  projet). Si les deux utilisent la même touche, le local l'emporte et le global est ignoré.
- **Plusieurs fonctions sur une touche** : elles partent dans l'ordre de la liste, que des
  boutons haut / bas changent.
- **Modèles** : des jeux de raccourcis qu'on importe, exporte et applique. Appliquer remplace
  les raccourcis existants qui utilisent les mêmes touches. Un modèle « clavier par défaut »
  reprend les raccourcis d'anciennes versions (liste non publiée). Le guide ne dit pas si un
  modèle est chargé à l'installation.
- Autres contrôleurs : MIDI, X-Keys, ShuttlePRO, Stream Deck (par un plugin), contrôleur
  web ; champs d'affichage pour le contrôleur web (titre, descriptions, couleur, image,
  vignette).
- Le guide ne parle ni d'appui long / relâchement, ni de touches de modification, ni de ce
  qui se passe pendant la saisie d'un texte.

## 2. Ce que fait VMA (proposition)
- **Réglages → Raccourcis** : la liste (touche, fonction, input, valeur ou durée, local /
  global), « Ajouter », « Modifier », « Supprimer », « Monter » / « Descendre ».
- **Touche** : « Trouver… », puis l'appui ; avec **Ctrl, Maj, Alt** si on les tient (Q2).
  Échap annule la capture.
- **Fonction** : choisie dans la table des fonctions de l'**API compat**
  ([`api-compat.md`](api-compat.md)), groupées par catégorie (transitions, overlays, son,
  sorties, replay, PTZ…). Une seule table pour l'API et les raccourcis : un raccourci est un
  appel compat enregistré, exécuté par le même code (`compat::resolve`).
- **Paramètres** : l'input (par sa clé stable `InputKey`, ou « suivre le numéro » : case à
  cocher), la valeur (`Value`), la durée pour les transitions. Seuls les paramètres que la
  fonction lit sont proposés.
- **Global** dans `settings.json` (dossier de config, comme les réglages de l'API) ; **local**
  dans le projet `.vma`. Le local l'emporte sur la même touche.
- **Plusieurs fonctions par touche**, dans l'ordre de la liste.
- **Déclenchement à l'appui**, une fois ; la répétition automatique du clavier est ignorée.
- **Pendant la saisie d'un texte** (nom d'input, adresse, lien…) : aucun raccourci ne part.
- **Conflits** : une touche déjà prise est signalée dans l'éditeur (« déjà utilisée par … »),
  sans être interdite, puisque la référence autorise plusieurs fonctions sur une touche.
- **Raccourcis actuels de VMA** (1–9 → Preview, Espace → Cut, Entrée → transition 1) : ils
  deviennent des raccourcis globaux ordinaires, présents au premier lancement et modifiables
  ou supprimables (Q1).
- **Import / export** d'un jeu de raccourcis en JSON propre à VMA (Q3) ; « Appliquer »
  remplace les raccourcis qui utilisent les mêmes touches, comme les modèles de la référence.
- Au journal, un raccourci a l'origine `Ui` (c'est un geste de l'opératrice). Le garde-fou
  des automates (ADR 0020) le compte donc comme un geste de commutation.

## 3. Hors de cette étape
- **MIDI, X-Keys, ShuttlePRO** : plus tard, sur demande ; il faudra une dépendance (ADR).
- **Stream Deck** : déjà possible par Companion, qui passe par l'API compat (Phase 5).
- **Champs d'affichage du contrôleur web** (titre, descriptions, couleur, image, vignette) :
  avec l'interface web de contrôle (Phase 8, à spécifier).
- **Raccourcis dynamiques** (variables d'input et de valeur) et **Telestrator** : non.
- Lire les fichiers de modèles de la référence : non (format non documenté).

## 4. Critères d'acceptation (E14 détaillé)
| # | Critère | Preuve |
|---|---|---|
| E14a | Ajouter un raccourci par l'éditeur (touche capturée avec ses modificateurs, fonction, input, valeur) ; l'appui envoie exactement les commandes de l'appel compat équivalent | test d'UI (`egui_kittest`) |
| E14b | Deux fonctions sur une touche partent dans l'ordre de la liste ; « Monter » inverse l'ordre | test d'UI |
| E14c | Local et global sur la même touche : seul le local part | test d'UI |
| E14d | Pendant la saisie d'un texte, aucun raccourci ne part ; la répétition automatique ne relance pas la fonction | test d'UI |
| E14e | Global gardé dans `settings.json`, local dans le projet (enregistrer, rouvrir) ; un ancien projet sans raccourcis s'ouvre | tests `vma-project` et `ui` |
| E14f | Input lié par sa clé : renuméroter les inputs ne change pas sa cible ; « suivre le numéro » vise le nouvel input n | test d'UI |
| E14g | Export puis import : mêmes raccourcis ; « Appliquer » remplace ceux des mêmes touches | test |
| E14h | Premier lancement : 1–9, Espace, Entrée marchent comme avant (les tests existants passent sans changement) | tests existants |

## 5. Plan
1. Modèle (`Shortcut`, `Trigger`, liste ordonnée), exécution par `compat::resolve`, global et
   local, déclenchement (E14a–d, f, h).
2. Éditeur dans Réglages (capture, choix de la fonction, paramètres, ordre, conflits).
3. Projet (champ optionnel, anciens fichiers lisibles) et import / export (E14e, g).
4. Checklist manuelle courte (le clavier de la partenaire, sous Windows aussi), ROADMAP.

## 6. Questions au mainteneur
- **Q1 — Raccourcis de départ.** **Recommandé** : garder 1–9 / Espace / Entrée comme
  raccourcis globaux de départ, modifiables et supprimables (la référence n'en a plus par
  défaut, mais VMA les a depuis la Phase 1 et la partenaire les a peut-être déjà essayés).
- **Q2 — Touches de modification.** **Recommandé** : oui (Ctrl / Maj / Alt + touche), pour
  avoir assez de touches pour 4 overlays, l'enregistrement, le stream… sans prendre les
  lettres seules.
- **Q3 — Format d'import / export.** **Recommandé** : JSON propre à VMA ; pas de lecture des
  modèles de la référence.

## 7. Fait (2026-12-02)
- **Moteur** : `vma_engine::Shortcut` / `ShortcutInput`, `State::shortcuts`,
  `Command::SetShortcuts` (réservée à l'opératrice), champ `shortcuts` du projet (absent
  s'il est vide ; les anciens projets s'ouvrent). [`commands.md`](commands.md).
- **API compat** : `compat::catalogue` (plus de 130 fonctions, catégories, paramètres lus,
  exemple de valeur), `shortcut_call`, `resolve_shortcut`. Un test vérifie que `resolve`
  connaît chaque fonction du catalogue avec les paramètres annoncés, et qu'un paramètre
  obligatoire absent est signalé.
- **Fenêtre** : `switcher/shortcuts.rs` ([`ui.md`](ui.md)) ; les globaux dans `settings.json`
  (`ApiControl::shortcuts` / `apply_shortcuts`), ceux de départ tant que le fichier n'en a
  pas.
- **Fichier d'export** : `{"format": "vma-raccourcis", "version": 1, "shortcuts": [...]}`.
  Un input visé par sa clé ne se retrouve que dans le même projet : pour passer d'une
  émission à l'autre, « Suivre le numéro ».
- **Ctrl** : Ctrl, ou la touche Commande de macOS.
- **Écart d'implémentation** : « Raccourcis clavier… » ouvre sa fenêtre à la place de
  Réglages (la référence en fait un onglet des réglages).
- Checklist : [`phase5-raccourcis.md`](../manual-tests/phase5-raccourcis.md) (vrai clavier,
  AZERTY, Windows).

## 8. Titres (Phase 8A, étape 7)
- Catégorie **Titres** : `SetText`, `SetImage`, `SetColor`, `SetTextColour`, visibilité,
  chronos (`SetCountdown`…), préréglages, `TitleBeginAnimation`, `AdjustTitleNumber`.
- Paramètre **« Champ »** (`Shortcut::selected`, envoyé en `SelectedName`) : choisi dans la
  liste des champs quand l'input est un titre déjà mis en page, sinon tapé ; vide : le premier
  champ du bon type. Pour les chronos : `Chrono1`, `Chrono2`…
