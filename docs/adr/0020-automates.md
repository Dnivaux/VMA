# ADR 0020 — Automates (plugins hors processus)

- **Statut** : **accepté** le 2026-11-30 (le mainteneur a retenu les trois recommandations des
  questions A–C)
- **Date** : 2026-11-30
- **Contexte** : [`phase-7.md`](../specs/phase-7.md) (7C, décisions Q9–Q10, critères G9–G11) ;
  ADR 0003 (état, commandes, `vma-control`), ADR 0007 (audio, vumètres), ADR 0009 (mémoire
  partagée de `vma-html`), ADR 0012 (API native), ADR 0014 (vignettes, MultiView)

## Constat
Ce qui existe déjà et que 7C réutilise :
- **Commandes** : un automate n'a besoin d'aucune commande nouvelle pour commuter
  (`SetPreview`, `Cut`, `CutDirect`, `Transition`, `OverlayIn`…). Chaque commande porte sa
  source (`Source::Ui`, `Api`, `Script`), écrite au journal.
- **API native** (127.0.0.1:8090) : `POST /commands`, `GET /state`, WebSocket `/events`
  (état et tally poussés, messages du client ignorés).
- **Vignettes** : le thread de rendu dessine déjà chaque input en 320×180 dans un atlas
  `Rgba8Unorm` (UI, MultiView). Elles ne quittent jamais le GPU.
- **Vumètres** : `vma-audio` publie crête, crête tenue et RMS par input et par bus, avant et
  après fader, dans des atomiques (`AudioMeters`). Seule l'UI les lit.
- **Mémoire partagée** : `vma-io-html` partage déjà des images entre deux processus par un
  fichier projeté (`memmap2`, `/dev/shm` sous Linux, dossier temporaire ailleurs).

Il manque donc trois choses aux plugins : savoir qu'ils sont des automates (origine et
garde-fou), voir les images, entendre les niveaux.

## Décision
1. **Un automate est un programme à part, client de l'API native.** VMA ne charge jamais de
   code tiers dans son processus : un automate qui tombe ferme sa connexion, rien de plus
   (G9). Il n'a pas d'autres droits qu'un client de l'API native.

2. **Une connexion WebSocket par automate : `GET /automate`.** Je n'ajoute pas un en-tête à
   `POST /commands`, pour trois raisons :
   - la connexion *est* l'automate : sa fin dit à VMA qu'il est parti, sans délai de garde ;
   - commandes, résultats, état, niveaux et images passent par un seul canal, plus simple à
     écrire pour un plugin (une IA comprise) ;
   - `/events` garde son contrat (messages du client ignorés).

   Le premier message du client est `{"type":"hello","name":"Réalisateur au son"}`. VMA
   répond par l'état et le tally (comme `/events`), puis le client envoie
   `{"type":"command","id":7,"command":{…}}` et reçoit `{"type":"result","id":7,…}`. Les
   abonnements (niveaux, images) se demandent par `{"type":"subscribe",…}`. La spec
   `api-native.md` décrira les messages.

3. **Origine `Automate` au journal.** `Source` (et `Origin`) gagne `Automate`. Chaque ligne
   du journal d'une commande d'automate porte en plus son nom (`"by":"Réalisateur au
   son"`), pour relire une émission après coup. Le nom n'est écrit qu'au journal.

4. **Garde-fou dans `State`, appliqué par `vma-control`.** `State.automation` :
   - `enabled` : le bouton « Automate » (toujours visible dans la barre du haut) ;
   - `hold_secs` : durée de la reprise en main, 30 s par défaut, réglable (Q10) ;
   - `held_until` : fin de la reprise en main en cours (heure murale en millisecondes, pour
     que l'UI et les automates affichent un compte à rebours sans que l'état change chaque
     seconde) ;
   - `automates` : les automates connectés (nom, connecté depuis, dernière commande).

   `vma-control` refuse toute commande d'origine `Automate` quand `enabled` est faux ou
   pendant une reprise en main, avec une raison lisible (« Automate coupé », « Opérateur aux
   commandes, encore 12 s »). Un geste de commutation de l'opérateur (question A) relance la
   reprise en main. Sa fin est vue par la boucle de `vma-control`, qui se réveille déjà
   régulièrement (`FEEDBACK_POLL`) ; elle publie alors un nouvel état. Les commandes
   refusées ne sont pas mises en attente : l'automate décide de nouveau au retour.

   Le garde-fou n'est **pas** enregistré dans le projet : le bouton est coupé à chaque
   démarrage (question C).

5. **Images : vignettes en mémoire partagée, à la demande (Q9).**
   - Un abonnement `{"type":"subscribe","thumbnails":{"fps":10}}` (10 au plus) lance la
     relecture ; elle s'arrête quand plus aucun automate n'est abonné. Sans abonné, le
     thread de rendu ne fait rien de plus qu'aujourd'hui.
   - Le thread de rendu copie, une image sur *k*, les cellules des inputs présents et une
     vignette du Program (réduite par la passe d'ajustement existante) dans un anneau de
     tampons de relecture, comme l'étage de sortie (pas d'allocation, pas d'attente).
   - Un thread `vma-thumbs` recopie les tampons relus dans un fichier projeté
     `vma-thumbs-<pid>` (0600 ; `/dev/shm` sous Linux, effacé à la fermeture). En-tête :
     version, compteur de publication (seqlock), nombre de cellules, 320×180, RGBA8
     R'G'B' Rec.709 pleine plage (ADR 0005) ; par cellule : numéro d'input (0 = Program),
     index d'image *n* du rendu. Deux jeux de cellules alternés, pour qu'un lecteur lent
     ne voie jamais une image à moitié écrite.
   - VMA répond à l'abonnement par le chemin du fichier et sa disposition. Un automate sur
     une autre machine n'a pas d'images (il garde état, niveaux et commandes) : c'est voulu,
     320×180 à 10 images/s par le réseau serait un autre chantier (NDI®, Phase 7 hors
     périmètre).

6. **Niveaux audio dans le canal de l'automate.** Un abonnement
   `{"type":"subscribe","levels":{"hz":20}}` (20 au plus) fait envoyer
   `{"type":"levels",…}` : par input (numéro, clé) et par bus, crête et RMS avant et après
   fader, en dBFS (`null` pour le silence, JSON n'a pas −∞). La tâche de la connexion lit
   les atomiques d'`AudioMeters` à son rythme, sans passer par `vma-control` ni par le
   thread audio. Un client lent saute des envois, comme pour l'état.

7. **Automate d'exemple : `vma-auto`, le réalisateur au son.** Crate `crates/auto`, binaire
   `vma-auto`, qui n'utilise que le canal ci-dessus (client `tungstenite`, déjà dans
   l'arbre ; aucune dépendance nouvelle). Réglages dans un fichier JSON : pour chaque micro
   (input par nom ou clé), la caméra qui le montre ; la vue large ; seuils (parole au-dessus
   du bruit de fond mesuré, hystérésis), durées de plan minimum (3 s) et maximum (20 s,
   puis vue large), vue large quand plusieurs voix parlent plus de 1,5 s ; transition (Cut
   par défaut). Sa logique de décision est une fonction pure (niveaux datés → plan voulu),
   testée sans VMA sur trois voix enregistrées (G10).

## Conséquences
- `core` n'est pas touché. `vma-engine` : `Source::Automate`, `State.automation`, refus et
  reprise en main dans `vma-control`, relecture des vignettes (anneau, thread
  `vma-thumbs`). `vma-api` : route `/automate`. `vma-ui` : bouton « Automate », compte à
  rebours, automates connectés, durée dans les Réglages. Nouvelle crate `vma-auto`.
- Coût du rendu avec un abonné : 9 copies de 230 Ko toutes les 5 images (8 inputs +
  Program, 10 images/s en 50p), ≈ 21 Mo/s vers la mémoire de l'hôte ; mesuré au soak G11.
- Un automate fait ce qu'un client de l'API native fait déjà : le garde-fou protège
  l'antenne des automates honnêtes mais maladroits, pas d'un programme hostile sur la
  machine (qui peut déjà tout faire par `POST /commands`).
- Hors 7C : VMA qui lance et surveille lui-même les automates (question B), images par le
  réseau, détection d'actions de jeu par apprentissage.

## Questions au mainteneur (tranchées le 2026-11-30 : la recommandation, chaque fois)
- **A — Quels gestes de l'opérateur coupent l'automate pour 30 s ?** **Recommandé** : les
  gestes de commutation, depuis l'UI ou l'API compat (Companion = les mains de l'opératrice)
  : Preview, Cut, transitions, T-Bar, overlays, FTB, lancement d'un replay. Pas les faders
  ni les réglages (baisser un micro ne doit pas arrêter le réalisateur au son).
  Alternative : tout geste de l'opérateur, quel qu'il soit.
- **B — Qui lance `vma-auto` ?** **Recommandé** : l'utilisateur, à côté de VMA (double-clic
  sur `vma-auto` avec son fichier de réglages, ou en ligne de commande) ; VMA montre qu'il
  est connecté. Alternative : une liste d'automates dans les Réglages de VMA, lancés et
  relancés par VMA (plus confortable pour la partenaire, mais plus long ; je le proposerais
  après la revue de 7C).
- **C — État du bouton « Automate » au démarrage.** **Recommandé** : coupé à chaque
  démarrage, pour qu'aucun automate ne commute l'antenne sans que l'opératrice l'ait voulu.
  Alternative : gardé dans le projet.
