# Test manuel — Titres natifs (Phase 8A, étape 9)

**But** : vérifier à l'écran, sur la machine de la partenaire, ce que la CI, les images de
référence et le soak couvrent par des tests : l'allure des titres, leur réglage, les
animations avec les overlays, les sources de données réelles (dont une adresse `https` et
une feuille Google Sheets), les fonctions compat depuis Companion. Critères H1–H7 de
[`phase-8.md`](../specs/phase-8.md), ADR 0021, format des modèles :
[`titres-modeles.md`](../specs/titres-modeles.md).

À faire en build release (`cargo run --release`, ou le paquet Windows). Pour chaque case,
noter ce qui a été vu, surtout quand ça ne va pas ou ne ressemble pas à la référence.

## Matériel
- [ ] Machine VMA : `…` (Linux / Windows), carte graphique : `…`
- [ ] Une sortie (plein écran ou enregistrement) pour voir les titres comme à l'antenne
- [ ] Companion avec le module de la référence (pour la partie API), version `…`
- [ ] Un tableur (Excel ou LibreOffice) et un compte Google (pour Google Sheets)

## Ajouter et régler un titre
- [ ] « Ajouter un input → Titre » : les six modèles sont là (Bandeau, Titre, Chrono, Bandeau
  défilant, Lieu et date, Logo d'angle). Ajouter « Bandeau » : il apparaît dans la barre des
  inputs, **sa vignette montre le bandeau** (pas un carré noir).
- [ ] Double-clic : les réglages montrent « Modèle : Bandeau » et un champ par valeur (Nom,
  Fonction, Couleur, Couleur2, CouleurTexte, Police).
- [ ] « En direct » coché : taper un nom, chaque lettre arrive au Preview / Program aussitôt.
  Accents et majuscules accentuées (« ÉLODIE ») corrects.
- [ ] « En direct » décoché : taper, rien ne bouge ; « Mettre à jour » envoie tout d'un coup ;
  « Annuler » oublie.
- [ ] Un nom très long : il rétrécit, puis se termine par « … » ; jamais hors du bandeau.
- [ ] Couleur : le sélecteur change la couleur du bandeau (avec la transparence).
- [ ] Police : écrire « Barlow Bold » au lieu de « Barlow Condensed Bold » : le nom change de
  police. Un nom inconnu : la police par défaut, pas d'erreur.
- [ ] Logo d'angle : « Choisir… » une image PNG avec transparence, puis une JPEG : elles
  s'affichent entières dans le coin ; « Retirer » les enlève. Une image illisible (un fichier
  texte renommé `.png`) : « Non dessiné : … » s'affiche dans les réglages, le reste du titre
  reste là.
- [ ] Position et taille : x, y, Taille 80 % : le titre se déplace et rétrécit autour de son
  centre ; « Remettre ».
- [ ] Mes modèles : copier `crates/titles/templates/titre.json` dans Documents/VMA/Titres,
  changer `"name"` ; il apparaît dans « Ajouter → Titre → Mes modèles ». Le modifier pendant
  que le titre est à l'antenne puis changer un champ : la nouvelle version s'affiche.

## Animations et overlays
- [ ] Bandeau dans l'overlay 1 (bouton de l'overlay) : il **entre** (fond en volet, texte en
  fondu glissé), pas d'un coup.
- [ ] Le sortir : il joue sa **sortie** (fondu), puis l'overlay s'éteint ; aucun clignotement
  à la fin (le titre ne réapparaît pas une image).
- [ ] Le sortir puis le rentrer aussitôt (avant la fin de la sortie) : il rentre, sans saut.
- [ ] Avec une transition de l'overlay en Fondu (Réglages → Overlays) : entrée et sortie
  restent propres. Noter si l'allure ressemble à la référence : `…`
- [ ] Bandeau défilant en overlay : le texte entre par la droite, défile régulièrement (pas
  de saccades), recommence ; ne déborde jamais sur l'étiquette « INFOS ». Une ligne par
  information, séparées par « • ».
- [ ] Chrono : « Régler » 2:00, « Démarrer » : il décompte à la seconde, s'arrête à 0:00 ;
  « Arrêter » / « Démarrer » reprend où il était ; −1 s / +1 s ; « Monte » coché : il compte.
  Comparer avec une montre sur 5 min : écart `…`.

## Préréglages
- [ ] Remplir le bandeau, « Nouveau préréglage » (nom « Gardienne ») ; un autre (« Ailier ») ;
  la liste et les flèches passent de l'un à l'autre, en boucle.
- [ ] « Exporter CSV… », ouvrir le fichier dans le tableur : une colonne « Préréglage » puis
  une par champ. Ajouter deux lignes, enregistrer en CSV (`;` d'Excel français), « Importer
  CSV… » : les nouveaux préréglages sont là, accents compris.
- [ ] Enregistrer le projet, le rouvrir : préréglages, position, valeurs et source gardés.

## Sources de données
- [ ] Un fichier CSV d'effectif (Nom;Poste) : « Source de données → Fichier… » ; « n ligne(s),
  m colonne(s) » s'affiche ; lier Nom → Nom, Fonction → Poste : le bandeau montre la ligne 1 ;
  flèches : lignes suivantes, en boucle.
- [ ] Modifier le fichier dans le tableur et enregistrer : le titre change en une seconde.
- [ ] Le même effectif en XLSX (Excel) puis en ODS (LibreOffice), avec deux feuilles :
  « Feuille » choisit la seconde.
- [ ] « Avance automatique toutes les 3 s » : les joueurs défilent ; « En boucle » décoché : il
  s'arrête au dernier.
- [ ] **Google Sheets** : une feuille partagée « Toute personne disposant du lien : lecteur » ;
  coller le lien de partage, « Lire l'adresse » : les colonnes arrivent ; changer une case dans
  Google Sheets : le titre suit en moins de 10 s (« Relue toutes les »).
- [ ] **Une adresse `https`** (un flux RSS d'actualités, par exemple) en « XML / RSS »,
  éléments `rss/channel/item`, Texte du défilant → `title` : les titres du flux défilent.
  Noter l'adresse : `…` (vérifie les certificats du système).
- [ ] Débrancher le réseau : « source illisible : … » s'affiche, le titre garde ses valeurs ;
  rebrancher : il reprend seul.

## API compat (Companion, Stream Deck)
- [ ] Dans Companion, une touche « HTTP request » :
  `http://<machine>:8088/api/?Function=SetText&Input=<n>&SelectedName=Nom.Text&Value=Zoë` :
  le nom change.
- [ ] `TitleBeginAnimation` (`Value=TransitionOut`, puis `TransitionIn`), `SetCountdown`
  (`Value=00:05:00`), `StartCountdown`, `PauseCountdown`, `NextTitlePreset`,
  `DataSourceNextRow` : chacun fait ce qui est attendu.
- [ ] **À comparer avec la référence** (si elle est disponible) : l'état XML
  (`http://<machine>:8088/api`) d'un titre : `type="GT"`, ses `<text index="0"
  name="Nom.Text">` ; les numéros de préréglage commencent-ils à 0 ou 1 ? `PauseCountdown`
  arrête-t-il ou bascule-t-il ? Noter : `…`
- [ ] Un raccourci clavier « SetText » avec le paramètre « Champ » (choisi dans la liste des
  champs du titre) et une valeur : la touche change le champ.

## Après
- [ ] Rien d'anormal dans le journal (`logs/commands-*.jsonl`) : les valeurs des sources
  apparaissent avec la source `Data`.
- [ ] Remarques sur l'allure des modèles (tailles, marges, couleurs, animations) comparés à ce
  que la partenaire utilise avec la référence : `…`
