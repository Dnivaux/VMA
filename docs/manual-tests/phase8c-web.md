# Test manuel — Contrôleur web (Phase 8C, étape 7)

**But** : vérifier sur les **tablettes et téléphones de la partenaire** ce que les tests
couvrent sans eux : l'ouverture par le QR code, la disposition sur iPad, iPhone et Android,
les gestes du direct, la tenue pendant une émission. Critères H11–H14 de
[`phase-8.md`](../specs/phase-8.md), ADR 0022.

À faire en build release (`cargo run --release`, ou le paquet Windows), la machine VMA et
les appareils sur le **même réseau** (Wi-Fi de la régie). Noter les modèles et versions.

## Matériel
- [ ] Machine VMA : `…` ; adresse sur le réseau : `…`
- [ ] Tablette(s) : `…` (iPad / Android, version), navigateur `…`
- [ ] Téléphone(s) : `…` (iPhone / Android, version), navigateur `…`

## Ouvrir
- [ ] Réglages → Contrôleur web : fermé au départ. Cocher « Ouvert… », « Appliquer au
  contrôleur web » : « à l'écoute sur 0.0.0.0:8092 », le lien et le QR code apparaissent.
- [ ] Scanner le QR code avec l'appareil photo de la tablette : la page s'ouvre, « Connecté »
  en haut à droite ; l'adresse ne montre plus le jeton.
- [ ] Ouvrir l'adresse sans le jeton (`http://…:8092/`) sur un autre appareil : refusé.
- [ ] Ajouter la page à l'écran d'accueil (Safari : Partager → Sur l'écran d'accueil) : elle
  se rouvre sans redemander le lien.
- [ ] Mot de passe : en poser un, appliquer ; un nouvel appareil le demande après le lien ;
  un mot de passe faux est refusé.
- [ ] « Nouveau lien » : toutes les tablettes perdent la connexion et sont refusées ; le
  nouveau QR code les reconnecte.
- [ ] Fermer VMA, le rouvrir : le même QR code marche encore (le lien est gardé).

## Mélangeur
- [ ] Preview et Program en vignettes qui bougent (5 images / s), les inputs en grille avec
  leurs vignettes, bord rouge (Program) et vert (Preview).
- [ ] Toucher un input : il passe en Preview (sur VMA aussi). Cut, les quatre transitions,
  Quick Play, FTB (allumé pendant le noir), overlays 1–4 (l'input en Preview), Enregistrer,
  Streamer : chacun fait son geste ; leurs états s'allument.
- [ ] Tourner la tablette : la disposition suit ; rien ne demande de survol ; les boutons se
  touchent sans viser (48 px au moins).

## Raccourcis
- [ ] Dans VMA, éditeur de raccourcis : cocher « Montrer dans le contrôleur web » sur trois
  raccourcis, un titre, une couleur, la vignette de l'input pour l'un : ils apparaissent
  dans la page Raccourcis, et marchent. Un raccourci du contrôleur sans touche est accepté.

## Match
- [ ] Page Match sur le téléphone : grands +1 / −1 par équipe, temps mort (restants),
  exclusion (liste de l'effectif), chrono (lancer / arrêter, ±1 s), période suivante. Le
  chrono et les exclusions défilent comme dans VMA ; le score change partout.

## Titres
- [ ] Page Titres : choisir un titre, taper un nom, « Mettre à jour » : le titre change à
  l'antenne ; « Revenir » oublie ce qui est tapé ; les préréglages se rappellent ; un titre
  sport : choisir l'équipe et le joueur ; overlay 1–4 le montre ou le retire.

## Tally
- [ ] Page Tally sur un téléphone posé sur une caméra : choisir son input ; l'écran entier
  passe au rouge à l'antenne, au vert en Preview, au noir sinon, sans retard visible.

## Stream Deck (Companion)
- [ ] Les fonctions propres à VMA (`ScoreAdjust`, `MatchClockStartStop`…) par l'action
  « HTTP request » (voir [`phase8b-match.md`](phase8b-match.md)) en même temps que les
  tablettes : rien ne se gêne.

## Pendant une émission
- [ ] Une heure avec trois appareils ouverts (dont un en Tally) : pas de déconnexion, pas
  d'image manquée sur VMA (Statistiques), la batterie du téléphone tient (noter la baisse).
- [ ] Le Wi-Fi coupé une minute puis revenu : la page se reconnecte seule.
