# ADR 0023 — Installeur et mises à jour (Velopack)

- **Statut** : **proposé** le 2026-12-09. Le mainteneur a demandé le 2026-12-07 « 8B → 8C →
  un prototype avec mises à jour Velopack + un soak d'1 h sous Windows », puis le 2026-12-09
  de tout finir dans la journée : le choix de Velopack est le sien ; les choix internes sont
  pris ici ; ce qui change pour l'opératrice est listé en fin d'ADR, à valider à la revue.
- **Date** : 2026-12-09
- **Contexte** : [`packaging-windows.md`](../specs/packaging-windows.md) (le zip d'essai, sans
  installeur ni mise à jour) ; décisions du mainteneur du 2026-12-02 (« préparer une version »
  à la fin) ; BRIEF §2.6 (licences, pas de GPL).

## Constat
- La partenaire reçoit aujourd'hui un zip d'artefact de CI, à débloquer et extraire à la main,
  et un nouveau zip à chaque correction : rien ne lui dit qu'une version plus récente existe.
- Le zip a la disposition de GStreamer (`bin\`, `lib\gstreamer-1.0\`, `libexec\`) ; c'est
  `launch.ps1` qui pose `PATH` et les variables de GStreamer avant de lancer `vma.exe`.
- Le dépôt GitHub est **public** : ses Releases se lisent sans jeton.

## Décisions

### 1. Velopack, sous Windows d'abord
- Bibliothèque `velopack` (MIT) dans `vma.exe`, **seulement sous Windows** (dépendance de
  cible de `app/`) ; outil `vpk` (MIT, outil .NET) dans le workflow de version. **Même version
  pour les deux**, fixée : `=1.3.39-g8d2844f`. La 1.2.161, dernière sans suffixe, tire
  `zip` 8 (huit alertes RustSec ouvertes) et `derivative` (abandonné) : `cargo deny` la
  refuse ; la 1.3.39 n'a ni l'un ni l'autre (`zip` 9, `ureq` 3 déjà dans le binaire). À
  remplacer par la prochaine 1.3 sans suffixe.
- Linux (AppImage, que Velopack sait faire) et macOS : plus tard, avec la préparation d'une
  version.

### 2. Installation
- `VMA-win-Setup.exe` : installation **par utilisateur**, sans droits d'administrateur, dans
  `%LOCALAPPDATA%\VMA\current\` ; raccourcis « VMA » dans le menu Démarrer et sur le bureau ;
  désinstallation par Paramètres → Applications. Les réglages, projets, autosauvegardes et
  enregistrements de l'opératrice sont ailleurs et restent.
- Disposition installée : `vma.exe`, `vma-auto.exe` et leurs DLL à la racine de `current\`,
  puis `lib\gstreamer-1.0\`, `libexec\gstreamer-1.0\`, `Licences\` (Velopack lance le
  programme principal à la racine du paquet). Comme l'installeur lance `vma.exe` sans
  `launch.ps1`, **`vma.exe` pose lui-même** le GStreamer qui est à côté de lui (ses plugins,
  son scanner, un registre à côté d'eux, refait après chaque mise à jour), en tout premier
  dans `main`, avant tout thread ; s'il ne trouve pas `lib\gstreamer-1.0` à côté de lui ou au-dessus (zip :
  `bin\..`), ou si le lanceur du zip a déjà posé les variables, il ne touche à rien.
- Le zip d'essai reste (lanceurs des soaks de la partenaire) et ne se met jamais à jour.

### 3. Les mises à jour : téléchargées seules, posées à la fermeture
- Source : les **Releases GitHub** de `Dnivaux/VMA`, versions publiées seulement (pas les
  « pre-release ») ; sans jeton (API publique, 60 requêtes par heure et par adresse : une
  par démarrage).
- Au démarrage, un thread `vma-update` demande s'il existe une version plus récente et la
  télécharge (un delta quand il peut, sinon le paquet complet). Hors ligne, ou GitHub
  injoignable : une ligne au journal, rien d'autre. Jamais pendant un soak ; `VMA_NO_UPDATE`
  coupe la recherche. Un VMA qui n'a pas été installé (build, zip) ne cherche rien.
- Une fois téléchargée, la barre du haut dit « Mise à jour *x.y.z* prête » (« Elle s'installe
  quand on ferme VMA ») : **elle est posée quand VMA se ferme**, sans fenêtre, après que les
  sorties ont été finalisées. Le bouton « Redémarrer et mettre à jour » ferme VMA, pose la
  mise à jour et relance VMA ; il est **grisé tant qu'un enregistrement ou un stream tourne**
  (« Après l'émission »). Rien n'est jamais posé ni relancé pendant une émission, et rien
  n'est imposé : fermer VMA suffit.
- Un VMA qui tombe ne pose rien : la mise à jour attend la prochaine fermeture normale.

### 4. Fabriquer une version
- Workflow `windows-release.yml`, à la demande, avec le numéro (`0.1.0`, semver) : build,
  `bundle.ps1` (le même paquet que le zip, mêmes contrôles de licences et d'éléments), mise à
  plat pour Velopack, `vpk download github` (la version d'avant, pour le delta), `vpk pack`
  (`--packId VMA`, `--mainExe vma.exe`), `vpk upload github --publish` sous l'étiquette
  `v<numéro>`. Le numéro vit dans le paquet Velopack ; celui des crates ne change pas tant
  qu'on n'a pas préparé de vraie version (CHANGELOG, BRIEF §12).
- **Pas de signature** pour le prototype : SmartScreen avertit au premier lancement de
  `Setup.exe` (« Informations complémentaires → Exécuter quand même ») ; la mise à jour, elle,
  ne redemande rien. La signature viendra avec la préparation d'une version.

## Conséquences
- Une dépendance de plus, Windows seulement, sans GPL (`cargo deny` vert) ; un accès réseau
  sortant vers GitHub au démarrage d'un VMA installé, sans aucune donnée envoyée.
- `vma.exe` s'occupe de son GStreamer : un `unsafe` de plus (`std::env::set_var`), dans
  `main` avant tout thread, justifié par un `// SAFETY:`.
- Une version publiée est vue par **tous** les VMA installés au démarrage suivant : on ne
  publie qu'un build dont la CI est verte.

## Écartés
- **MSI / WiX** : droits d'administrateur, pas de delta, pas de mise à jour intégrée.
- **MSIX / Microsoft Store** : signature obligatoire, bac à sable gênant pour GStreamer et la
  capture.
- **Un updater maison** (`self_update`…) : téléchargement complet à chaque fois, remplacement
  d'un exécutable en cours et retour arrière à écrire nous-mêmes.
- **Poser la mise à jour au démarrage** : retarde l'ouverture de VMA, peut-être juste avant
  une émission.

## Ce qui change pour l'opératrice (à valider à la revue)
1. VMA s'installe par `VMA-win-Setup.exe` (sans administrateur) et s'ouvre par le menu
   Démarrer ou le bureau ; le zip reste pour les tests.
2. Une mise à jour se télécharge seule et s'installe **à la fermeture de VMA** ; la barre du
   haut le dit ; « Redémarrer et mettre à jour » seulement hors émission.
3. Pas de question au démarrage, pas de mise à jour imposée, rien pendant une émission.
