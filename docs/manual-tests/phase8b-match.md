# Test manuel — Équipes et match (Phase 8B, étape 4)

**But** : jouer un **match à blanc** avec la partenaire, comme un vrai : préparer les
équipes, présenter le match, suivre le score, le chrono, les exclusions et les temps morts,
montrer les titres sport. La CI, les images de référence et le soak `--match-load` couvrent
le reste par des tests. Critères H4, H8, H9 de [`phase-8.md`](../specs/phase-8.md) ; données
et modèles : [`titres-modeles.md`](../specs/titres-modeles.md).

À faire en build release (`cargo run --release`, ou le paquet Windows). Pour chaque case,
noter ce qui a été vu, surtout quand ça ne va pas, quand un geste est lent ou mal placé.

## Matériel
- [ ] Machine VMA : `…` (Linux / Windows), carte graphique : `…`
- [ ] Une sortie (plein écran ou enregistrement) pour voir les titres comme à l'antenne
- [ ] Les logos des deux clubs (PNG avec transparence), quelques photos de joueuses (JPEG)
- [ ] L'effectif d'une équipe dans un tableur (numéro, prénom, nom, poste)
- [ ] Companion et un Stream Deck (pour la dernière partie), version `…`

## Préparer les équipes (« Équipes »)
- [ ] Bouton « Équipes » de la barre du haut : la fenêtre s'ouvre sur l'équipe domicile.
- [ ] Nom, nom court (3 lettres), les deux couleurs, le logo (« Choisir… »), l'entraîneur.
  Le texte est pris quand on quitte le champ (Tab ou clic ailleurs).
- [ ] Coller l'effectif depuis le tableur (sélectionner les lignes, Ctrl+C, « Coller depuis un
  tableur », Ctrl+V, « Ajouter ces joueurs ») : chaque joueuse à sa ligne, accents corrects.
- [ ] Corriger un numéro, un nom ; ajouter une joueuse ; en retirer une ; « Trier par
  numéro ». Une photo par « Choisir… ».
- [ ] « Exporter CSV… » puis « Importer CSV… » sur l'autre équipe : même effectif.
- [ ] « Enregistrer l'équipe… » (fichier `.vma-equipe`), fermer VMA, le rouvrir sur un projet
  neuf, « Charger une équipe… » : tout revient (logo et photos compris).
- [ ] Onglet « Match et règles » : Handball (2 × 30 min, chrono qui monte, exclusions de
  2 min, temps morts de 60 s, 3 par équipe). Passer sur Basket puis revenir : les réglages
  suivent le sport. Présentation : compétition, lieu, date, heure, arbitres.
- [ ] Enregistrer le projet, le rouvrir : équipes, règles, présentation et score reviennent.
  Déplacer le dossier du projet (logos et photos dedans) : retrouvés.

## Les titres sport
- [ ] « Ajouter un input → Titre → Sport » : les 12 modèles sont là. Ajouter Score, Score
  large, Présentation, Composition, Joueur, But, Exclusion, Temps mort, Mi-temps, Arbitres,
  Changement, Statistique. Les vignettes montrent chaque titre.
- [ ] Présentation, Composition (choisir l'équipe dans ses réglages), Arbitres : à l'antenne
  en overlay, propres, lisibles de loin, rien ne déborde.
- [ ] Joueur : choisir la joueuse dans ses réglages (liste de l'effectif) : numéro, nom,
  poste, couleurs du club, photo. Une joueuse sans photo : pas de cadre vide.
- [ ] Changement : la joueuse qui entre et celle qui sort.
- [ ] Statistique : taper les valeurs (ou les lier à un fichier, 8A).

## Le match (« Match »)
- [ ] Bouton « Match » de la barre du haut : la fenêtre reste ouverte à côté du Program,
  sans gêner. Les boutons sont assez grands pour un geste rapide.
- [ ] Score en overlay 1. « +1 » de chaque équipe : le score change **partout** (Score,
  Score large, But, Mi-temps) en moins d'une image ou deux. « −1 » corrige.
- [ ] « But de… » : choisir la buteuse : le titre But la montre (le choisir dans ses réglages,
  ou la même que Joueur), Mi-temps liste les buteuses « Faure (3) ».
- [ ] « Lancer le chrono » / « Arrêter » : le chrono du Score part et s'arrête à l'image ;
  « +1 s » / « −1 s » ; taper « 12:34 » puis Entrée.
- [ ] Laisser filer jusqu'à 30:00 (ou régler la durée à 1 min dans les règles) : le chrono
  s'arrête seul à la fin de la période. « Période suivante » : 2e mi-temps, chrono à 00:00.
- [ ] « Exclusion 2 min » : choisir une joueuse (ou taper un numéro) : sous le score, son
  numéro et 2:00 qui descend **avec** le chrono du match (arrêter le match : l'exclusion
  s'arrête aussi). Elle disparaît seule à 0:00. Deux exclusions par équipe sous le score.
- [ ] Titre Exclusion sur la joueuse exclue : son chrono à elle.
- [ ] « Temps mort » : le chrono du match s'arrête, le temps mort compte 1:00 (Score et titre
  Temps mort avec le logo de l'équipe), « restant » diminue. « Lancer le chrono » le termine ;
  « Fin du temps mort » aussi.
- [ ] « Nouveau match » : demande confirmation, puis tout repart de zéro (équipes gardées).

## Raccourcis et Stream Deck
- [ ] Éditeur de raccourcis : catégorie « Match (propres à VMA) » ; `ScoreAdjust` sur une
  touche avec l'équipe « Visiteur » ; `MatchClockStartStop` sur la barre d'espace (ou autre).
  Les touches marchent.
- [ ] Companion, action « HTTP request » :
  `http://<machine VMA>:8088/api/?Function=ScoreAdjust&SelectedName=Home` sur un bouton,
  `…Function=ScoreAdjust&SelectedName=Home&Value=-1` sur un autre,
  `…Function=MatchClockStartStop`, `…Function=MatchTimeout&SelectedName=Away`,
  `…Function=MatchSuspension&SelectedName=Home&Value=7` : chaque bouton fait son geste.

## À la fin
- [ ] Un match entier à blanc sans geste raté ni titre faux. Noter ce qui manque, ce qui
  devrait être ailleurs, ce qui est trop petit ou trop lent.
