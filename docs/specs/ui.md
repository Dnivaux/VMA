# Spec — `ui` (Phase 1)

- **Statut** : validé (2026-10-26), complété par l'alignement sur la référence
  ([`phase-1.md`](phase-1.md) §7, validé le 2026-10-26)

## Règle
L'UI **ne modifie jamais l'état** : chaque action envoie une `Command` (`CommandSender`) et
l'affichage relit le snapshot `State` (une fois par frame). Elle ne bloque jamais sur le
moteur : si une commande est refusée ou que le canal est plein, un message s'affiche.

On reproduit l'**organisation et les comportements** d'un mélangeur logiciel classique
(Preview à gauche, Program à droite, barre d'inputs en bas), **avec notre propre style
visuel** : couleurs, icônes, textes et proportions sont les nôtres (BRIEF §2.1–2.2).

## Disposition
```
┌─────────────────────────────┬────────────┬─────────────────────────────┬────────────┐
│ PREVIEW  (tally vert)       │ Quick Play │ PROGRAM  (tally rouge)      │ Statis-    │
│                             │ Cut        │                             │ tiques     │
│  ▶ ❚❚ ⟲  ──●────── 00:12    │ [1] Fade   │  ▶ ❚❚ ⟲  ────●──── 01:03    │            │
│  (contrôles si vidéo)       │ [2] Fade   │  (contrôles si vidéo)       │ (Phase 0   │
│                             │ [3] Fade   │                             │  + par     │
│                             │ [4] Cut    │                             │  input)    │
│                             │ ║ T-Bar ║  │                             │            │
├─────────────────────────────┴────────────┴─────────────────────────────┤            │
│ Inputs                                                    [+ Ajouter]  │            │
│ ┌────────┐ ┌────────┐ ┌────────┐ ┌────────┐                            │            │
│ │vignette│ │vignette│ │vignette│ │ signal │                            │            │
│ │  live  │ │  live  │ │  live  │ │ perdu  │                            │            │
│ │1 Cam 1 │ │2 Clip  │ │3 Fond  │ │4 Cam 2 │                            │            │
│ │✕ QP Cut│ │✕ QP Cut│ │✕ QP Cut│ │✕ QP Cut│                            │            │
│ │        │ │  Loop  │ │        │ │        │                            │            │
│ └────────┘ └────────┘ └────────┘ └────────┘                            │            │
└────────────────────────────────────────────────────────────────────────┴────────────┘
```
- **Vignettes** : image live de chaque input (petite taille, cadence réduite), numéro, nom, état
  (« signal perdu », « tentative n »), mode (taille, cadence, format) au survol.
- **Tally** : cadre **rouge** = Program, **vert** = Preview ; pendant une transition, les deux
  inputs concernés sont rouges.
- **Souris** (comportement de la référence) : clic sur une vignette = `SetPreview` ;
  **double-clic sur le titre = réglages de l'input** (nom ; couleur pour un input couleur ;
  Loop et position pour une vidéo) ; boutons sous la vignette : Fermer (`RemoveInput`),
  Quick Play (`QuickPlay { input }`), Cut (`CutDirect`), Loop (`SetLoop`, vidéos).
- **Colonne centrale** : Quick Play (`QuickPlay { input: None }`), Cut, 4 boutons de transition
  (`Transition { button }`) avec un menu pour l'effet et la durée (`SetTransition`), T-Bar
  verticale (`SetFader`, effet du bouton 1). Pendant une transition minutée, une barre de
  progression avance sur le bouton actif.
- **Contrôles vidéo** sous Preview et Program quand l'input est une vidéo : lecture / pause,
  redémarrage, position (`Play`, `Pause`, `Restart`, `SetPosition`).
- **Ajouter** : Capture (liste des périphériques de `io-gst`), Vidéo, Image (sélecteur de
  fichier `rfd`), Couleur (sélecteur egui), Source de test.
- **Réglages** (fenêtre) : durée et effet de Quick Play, options d'auto-lecture, domaine de
  mixage.

## Raccourcis clavier
| Touche | Commande |
|---|---|
| `1`–`9` | `SetPreview` de l'input n° 1–9 |
| `Espace` | `Cut` |
| `Entrée` | `Transition { button: 1 }` |

Inactifs quand un champ texte a le focus. Raccourcis configurables (comme dans la référence,
où l'utilisateur les définit lui-même) : Phase 5.

## Statistiques (ajouts au panneau Phase 0)
Par input : état, mode (taille, cadence, format), images reçues / s, répétées, sautées,
latence arrivée → tick p50 / p99, conversions `videoconvert`. Global : commandes reçues /
refusées, `journal_dropped`.

## Mise en œuvre (étape 4 du plan, 2026-10-26)
- `vma_ui::Switcher` : toute la surface de mélange. Il ne lit qu'une `View` (snapshot `State`,
  `CommandSender`, identifiants de textures egui, dernier tick rendu, dernier refus) et ne
  possède aucun objet GPU : les tests le font tourner sans fenêtre ni moteur.
  `MainUi` le relie au moteur (trois `FrameReader` : Program, Preview, atlas des vignettes,
  mis à jour en début de frame, invariant ADR 0001).
- Ajouter : **Couleur** (6 couleurs prêtes + sélecteur) et **Mire** ; Caméra, Vidéo, Image
  sont grisés jusqu'aux étapes 5–8 (actifs depuis l'étape 8c). Une session normale démarre **vide**, comme la référence
  (le mode `--soak` met une mire à l'antenne).
- **Contrôles vidéo** sous Preview / Program (lecture, pause, position) : reportés à
  l'étape 8, avec les vidéos (faits à l'étape 8c) ; le bouton Loop des vignettes et des
  réglages est déjà là.
- T-Bar : barre verticale, **haut = Program seul, bas = transition terminée**. Arrivée en bas,
  la transition se termine (échange) et le reste du geste est ignoré ; au relâchement, la
  T-Bar repart en haut (observé sur la référence). Chaque position n'est envoyée qu'une fois.
- La barre de progression d'une transition minutée s'affiche sous le bouton qui l'a lancée
  (bouton 1 pour `Entrée`) ; Quick Play n'en a pas encore.
- Menu d'un bouton de transition : **clic droit** (effet Fade / Cut, durée en ms).
- Refus du moteur (`ControlStats::last_rejection`) et canal plein : message dans la barre du
  haut pendant 4 s.
- Barre du haut : Réglages, et un interrupteur **Statistiques** pour libérer de la place.
- Panneau Statistiques : + commandes acceptées / refusées, lignes de journal écrites / perdues.
- Le glyphe « ✕ » manque dans les polices d'egui : le bouton Fermer affiche « × ».
- Journal activé par défaut dans `logs/` (`--journal-dir <dossier>`, `--no-journal`).
- *(Étape 6)* Panneau Statistiques, section **Inputs** : une ligne par input doté d'un feed
  (format source, reçues / s sur ~1 s, répétées, sautées, latence p50 / p99 / max). Le nombre
  de conversions `videoconvert` arrivera avec `io-gst` (étape 7).

## Mise en œuvre (étape 8c, 2026-10-27) : capture, fichiers, contrôles vidéo
- L'UI ne dépend pas de GStreamer : `MainUi` reçoit un `IoStatus` (implémenté par l'app
  au-dessus de `vma_io_gst::IoRuntime`) : GStreamer indisponible, périphériques connectés,
  mode de capture et conversion par input. `MainUi` possède `vma-io` et le libère après le
  moteur. Le `Switcher` lit ces infos dans `View::io` (`IoView`), plus `Timelines` pour la
  position des vidéos.
- **Ajouter** :
  - **Caméra / capture** : sous-menu des périphériques connectés, nom affiché, identifiant au
    survol, « Aucun périphérique détecté » sinon ; `AddInput { Capture, name: nom du
    périphérique }` ;
  - **Vidéo…** et **Image…** : le `Switcher` ne fait que noter la demande
    (`take_file_request`) ; `MainUi` ouvre le sélecteur natif `rfd` sur un thread à part
    (`vma-file-dialog` : l'UI continue de s'afficher), puis envoie `AddInput { File | Image }`.
    Filtres : vidéos (mp4, mov, mkv, webm, avi, m4v, mxf, ts, mts), images (png, jpg, jpeg),
    et « Tous les fichiers ». Linux : portail XDG (pas de GTK lié) ;
  - **GStreamer introuvable** : Caméra et Vidéo grisés avec un message dans le menu, et un
    avertissement permanent dans la barre du haut (raison au survol) ; les images restent
    possibles.
- **Contrôles vidéo** sous Preview et Program quand l'input affiché est une vidéo : Lecture
  / Pause (selon `playing` de l'état), Début (`Restart`), temps « 00:12 / 01:03 » (« · fin »
  à la fin sans Loop), curseur de position : `SetPosition` envoyé une fois, au relâchement (ou
  à une valeur posée au clavier / par l'accessibilité), le curseur suit la souris pendant le
  glissé. Pas de glyphes ▶ / ⏸ : les polices d'egui ne les ont pas toutes, libellés texte.
- **Vignettes** : au survol, le mode (« Mode 1280x720 30p MJPEG → 1280x720 I420 30p » pour une
  capture, le format livré sinon).
- **Statistiques**, par input : mode de capture, conversion (« aucune » ou « videoconvert
  (CPU) »).

## Phase 2 — Sorties (étape 5, 2026-10-31)
- **Barre du haut** : **Enregistrer** (toutes les sorties d'enregistrement ; pendant
  l'enregistrement, bouton rouge « REC hh:mm:ss », un clic l'arrête), **Streamer** (toutes les
  destinations ; « EN DIRECT hh:mm:ss » ; grisé sans destination), interrupteur **Sorties**
  (« Sorties (erreur) » quand une sortie est en erreur).
- **FTB** dans la colonne de transition, sous les 4 boutons : rouge tant que les sorties sont
  au noir ou en fondu, barre de progression pendant le fondu, durée au **clic droit** (ms).
  La vue Program de l'UI ne change pas (seules les sorties passent au noir).
- **Fenêtre Sorties** : une carte par sortie (nom, type, état, encodeur retenu et fichier quand
  elle tourne, raison d'une erreur). À l'arrêt, les réglages se modifient dans un brouillon
  local : enregistrement (dossier, avec « Parcourir… » ouvert par `MainUi` sur un thread à
  part ; codec H.264 / HEVC ; conteneur MKV / MP4 ; débit automatique ou en kb/s), stream
  (RTMP : adresse, clé ; SRT : mode appelant / écoute, hôte, port, latence, phrase de passe ;
  débit). **Appliquer** envoie `UpdateOutput` ; **Démarrer** envoie d'abord les réglages non
  appliqués, puis `StartOutput` ; **Annuler**, **Supprimer**. En marche : un résumé des réglages
  et **Arrêter**. « + Destination de stream » (3 au plus) ouvre un formulaire, « Ajouter »
  envoie `AddOutput`.
- **Secrets** : clé de stream et phrase de passe dans des champs mot de passe, jamais affichées
  ni dans un libellé ; relues d'un journal, le champ est vide (« à saisir de nouveau »).
- **Statistiques**, section Sorties (`vma_ui::output_stats`, testable sans moteur) : pour chaque
  sortie qui n'est pas à l'arrêt, état, encodeur, fichier, durée, débit sur la dernière
  seconde, taille, images envoyées / perdues (rouge si non nul), file d'attente, reconnexions
  (streams). En dessous : images non relues par le rendu et images perdues faute d'image libre
  (pool), affichées dès qu'une sortie est attachée. Durée, débit et taille viennent de
  `vma-io` par `IoStatus::output_activity`.
- *(Étape 6)* Stream en reconnexion : « reconnexion (essai n) » et la raison, dans la fenêtre
  Sorties et les Statistiques ; nombre de connexions perdues depuis le démarrage
  (`OutputActivity::reconnections`).
- Glyphes « ● » et « ⚠ » absents des polices d'egui : libellés texte (« REC », « (erreur) »).

## Phase 2 — Sortie plein écran (étape 8, 2026-11-01)
- **Fenêtre Sorties** : « + Plein écran » (une seule) ajoute la sortie sur l'écran proposé par
  défaut : le **deuxième** de la liste s'il y en a plusieurs (le premier est souvent celui de
  l'opérateur), sinon le seul. Sa carte : liste déroulante **Écran** (« DP-2 · 1920 × 1080 ·
  50 Hz »), puis Démarrer / Appliquer / Annuler / Supprimer comme les autres sorties ; en
  marche, l'écran et **Arrêter**. Avertissements sous la carte : écran **non branché** (« la
  sortie n'est pas affichée » si elle est en marche), **un seul écran** (« la sortie couvrira
  cette fenêtre »), fréquence de l'écran qui n'est pas un multiple de la cadence maître
  (« saccades » : 60 Hz pour du 50p ; 59,94p sur 60 Hz n'est pas signalé, une image répétée
  toutes les 17 s).
- **Liste des écrans** : egui ne la donne pas. L'application fait tourner eframe sur **sa
  propre boucle winit** (`eframe::create_native`, enveloppée par `app/src/screens.rs`) et
  interroge le système au démarrage puis au plus une fois par seconde
  (`ActiveEventLoop::available_monitors`, liste tenue par winit : peu coûteux) ; l'UI la lit
  dans `vma_ui::Screens`. Nom de l'écran donné par le système (sinon « Écran n »), taille en
  pixels, fréquence ; l'index dans la liste est celui que prend `ViewportBuilder::with_monitor`.
  Liste journalisée au démarrage et à chaque changement (`screens=[…]`).
- **Fenêtre plein écran** (`fullscreen.rs`) : un *viewport* egui **différé** (sa fonction de
  dessin tourne à son propre rythme, même quand la fenêtre principale ne se redessine pas),
  ouvert tant que la sortie est en marche **et** son écran branché, plein écran sans bordure
  sur cet écran (`with_monitor` : `xdg_toplevel.set_fullscreen(output)` sous Wayland), sans
  barre des tâches, **sans prendre le focus** (le clavier reste à la fenêtre principale),
  titre « VMA — Program », identifiant d'application **`vma-program`** (règles du
  compositeur). Image du Program **après FTB** (lecteur `Readers::fullscreen`), proportions
  conservées, bandes noires, curseur masqué. Elle prend l'image la plus récente au début de
  chacune de ses frames (invariant ADR 0001 : sa frame précédente est soumise avant que sa
  fonction ne soit rappelée).
- **Fermeture** : par le système (Alt+F4, raccourci du compositeur) → `StopOutput`, journalisé.
  egui ne ferme la fenêtre que quand la fenêtre principale cesse de la montrer ; sur un seul
  écran, la fenêtre principale qu'elle couvre n'est plus redessinée (Wayland) : la fenêtre
  plein écran lit donc l'état elle-même et **se masque** dès que la sortie n'est plus en marche
  (et se réaffiche si elle repart avant d'avoir été fermée). Échap ne l'arrête **pas** (écran
  du public ; à confirmer, question 19 de la checklist d'observation).
- **Statistiques** : section plein écran (dès la première image affichée) — images du Program
  affichées et rafraîchissements de la fenêtre, images **sautées** (publiées par le rendu,
  jamais montrées : rouge si non nul), plus long écart entre deux rafraîchissements. Mêmes
  chiffres dans le rapport de soak (section « Plein écran (B12) », informative).
- **Ligne de commande** : `--fullscreen <écran>` (nom, ou numéro à partir de 1) ajoute et
  démarre la sortie au lancement (commandes `Script`, journalisées).

## Phase 3 — Mélangeur audio (étape 4, 2026-11-03)
- **Panneau « Mélangeur »**, en bas à droite, à côté de la barre d'inputs (organisation de la
  référence, validée par le mainteneur le 2026-11-03), redimensionnable, largeur de départ :
  toutes ses tranches, au plus 60 % de la fenêtre (les inputs défilent à gauche) ; affiché
  par défaut, interrupteur **Mélangeur** dans la barre du haut (comme Statistiques). Une **tranche par
  input avec son**, dans l'ordre des inputs (« n Nom ») : vumètre stéréo, fader vertical,
  à côté **Muet** (rouge), **Solo** (jaune), envois **M / A / B** ; sous le fader, le niveau
  (« −8,0 dB », « −∞ dB »), **Suit l'image** (audio-follow-video) et le **décalage** (ms,
  0 à 1 000). Puis les tranches **Master**, **Bus A**, **Bus B** (vumètre, fader, Muet) et
  **Casque** (vumètre ; « Master » ou « Solo » selon ce qu'il écoute ; AFL / PFL). Le choix
  du périphérique du casque viendra avec l'étape 5.
- **Fader** : en dB, linéaire de −60 dB (en bas : **−∞**) à +10 dB, trait à 0 dB ; chaque
  nouvelle valeur (au dixième de dB) est envoyée pendant le glissement
  (`SetInputGain` / `SetBusGain`) ; **double-clic : 0 dB**.
- **Vumètres** : RMS en barre (vert sous −18 dBFS, jaune jusqu'à −6, rouge au-dessus), crête
  en trait, crête maintenue en blanc, échelle −60 à 0 dBFS, après fader ; lus à chaque frame
  UI dans `AudioView::levels` (`AudioMeters` du moteur), jamais dans l'état. Nom accessible :
  « Vumètre 5 clip : crête −6,0 dB, RMS −9,0 dB », « … : pas de son ».
- *(Étape 5)* **Ajouter → Son (micro, ligne)** : les entrées audio de `vma-io` (nom du
  périphérique), `AddInput { AudioDevice }` nommé comme lui. Vignette d'un input son seul :
  « Son seul » quand il est en marche, ni Quick Play ni Cut. Tranche **Casque** : liste
  **Sortie** (« Par défaut » et les sorties audio, `SetMonitor`), « Casque muet » (raison au
  survol) s'il ne joue pas, « Casque coupé » s'il est désactivé pour la session
  (`IoStatus::headphones` → `None`).
- *(Étape 6)* **Ajouter → SRT…** : fenêtre « Nouvel input SRT » (mode Appelant / Écoute,
  hôte, port, latence, phrase de passe dans un champ mot de passe), **Ajouter** envoie
  `AddInput { Srt }`, **Annuler** ferme.
- **Fenêtre Sorties** : chaque sortie (sauf le plein écran) a **Son : Master / Bus A /
  Bus B** (`SetOutputBus`), grisé pendant qu'elle tourne.
- Tests d'UI dans une fenêtre de 1 920 × 1 040 (écran 1080p) : inputs et mélangeur côte à
  côte.

## Phase 4 — Overlays (étape 3, 2026-11-09)
- **Vignettes** : sous les boutons de chaque input qui a une image, 4 petits boutons **1 2 3 4**
  : l'input entre dans ce channel, ou en sort s'il y est (`OverlayToggle`) ; le bouton du
  channel où il est apparaît enfoncé. Infobulle « Mettre en overlay *n* » / « Retirer de
  l'overlay *n* ».
- **Tally** : un input dans un overlay (entré ou en train d'entrer) est **rouge** comme au
  Program (à confirmer sur la référence).
- **Réglages** : section « Overlays (entrée et sortie) », une ligne par channel : effet (Fade /
  Cut) et durée (ms) → `SetOverlayTransition`.
- **Format de la source** : « avec alpha » dans l'infobulle des vignettes et les
  Statistiques (étape 2).
- Tests sans fenêtre : `switcher::overlay_buttons_and_channel_settings` (boutons par carte,
  état enfoncé, aucun bouton pour un son seul, réglage d'un channel),
  `tally::tests::an_input_in_an_overlay_is_on_air`.

## Interface familière — passe de disposition (2026-11-11)
Demandée par le mainteneur avant les réponses de la partenaire : la disposition suit ce que
dit le guide public de la référence ([`ui-inventaire-reference.md`](ui-inventaire-reference.md)),
la partenaire compare ensuite ([`observation-reference-interface.md`](../manual-tests/observation-reference-interface.md)).
Remplace le schéma de « Disposition » ci-dessus. **Icônes Lucide** depuis le 2026-11-11
([ADR 0011](../adr/0011-identite-visuelle.md)) : icône + texte pour les commandes principales,
icône seule (infobulle, nom accessible inchangé : « × », « QP », « Cut », « Loop », « Lecture »,
« Pause », « Début ») sur les tuiles et les contrôles vidéo ; les « … » du schéma sont des
chevrons (transitions) et des rouages (sorties). « + Ajouter » s'appelle « Ajouter un input ».
Palette et police : ADR 0011, ouvertes.
```
┌──────────────────────────────────────────────────────────────── [Réglages] [À propos] ┐
│ PREVIEW · n nom (vert)        │ Quick Play   │ PROGRAM · n nom (rouge)               │
│                               │ Cut          │                                       │
│  (contrôles si vidéo)         │ 1 · Fade [… ]│  (contrôles si vidéo)                 │
│                               │ 2 · Fade [… ]│                                       │
│                               │ 3 · Fade [… ]│                                       │
│                               │ 4 · Cut  [… ]│                                       │
│                               │ FTB          │                                       │
│                               │ ║ T-Bar ║    │                                       │
│                               │ Overlays     │                                       │
│                               │ [1][2][3][4] │                                       │
├─ (séparateur à tirer : plus de rangées d'inputs) ──────────────┬─────────────────────┤
│ ┌ n nom ──┐ ┌ n nom ──┐ ┌ n nom ──┐ …  (rangées qui se suivent)│ Mélangeur audio     │
│ │vignette │ │vignette │ │vignette │                            │                     │
│ │× QP Cut Loop│                                                │                     │
│ │1 2 3 4 Son│                                                  │                     │
├────────────────────────────────────────────────────────────────┴─────────────────────┤
│ + Ajouter │ Enregistrer […] Streamer […] Plein écran […] │ Sorties    Mélangeur  Statistiques │
└──────────────────────────────────────────────────────────────────────────────────────┘
```
- **Barre du haut** : messages à gauche (place des presets, Phase 5) ; Réglages et À propos à
  droite.
- **Barre du bas** : « Ajouter un input » ; chaque sortie est un bouton qui démarre / arrête
  (durée à côté quand elle tourne) et un « … » qui ouvre ses réglages (fenêtre Sorties), comme
  le rouage de la référence. **Plein écran** : démarre / arrête le plein écran ; sans plein
  écran, ouvre Sorties. À droite : Mélangeur et Statistiques (bascules).
- **Colonne centrale** : « … » à côté de chaque bouton de transition (effet et durée ; le clic
  droit reste) ; sous la T-Bar, un bouton par **overlay channel** (nom accessible « Canal
  d'overlay n ») : allumé quand le channel montre son input, un clic le sort
  (`OverlayOut`) ou rentre l'input qu'il montrait en dernier (`OverlayIn`) ; grisé s'il n'a
  jamais servi.
- **Tuile** : titre en haut (numéro, nom ; double-clic = réglages), vignette (clic = Preview,
  double-clic = réglages), puis × QP Cut Loop, puis 1–4 et **Son** (`SetInputMute`, rouge
  « Muet » quand coupé, nom accessible « Son de l'input n ») pour un input qui a du son.
- **Plusieurs rangées** : les tuiles passent à la ligne ; le séparateur au-dessus des inputs se
  tire. Au démarrage, les inputs prennent la hauteur que Preview et Program laissent.
- **Réglages → Affichage** : vignettes petites (128 × 72), moyennes (160 × 90, défaut),
  grandes (224 × 126) ; réglage de l'UI, pas une commande (non sauvegardé avant les projets).
- **Capture sans fenêtre** pour relire la disposition : `cargo test -p vma-ui --test switcher
  -- --ignored screenshot` → `target/ui-screenshots/main.png` (egui_kittest + wgpu, en test
  seulement).
- Reste pour plus tard (petites fonctions, une par une) : catégories, cadenas, annuler la
  fermeture, grand aperçu, instantané, pause live, overlay en Preview (clic droit), replier
  une tuile, réordonner par glisser.

## Critères d'acceptation
| Critère | Test |
|---|---|
| Chaque clic, double-clic, bouton, menu, T-Bar et raccourci émet exactement la `Command` attendue (A11) | `crates/ui/tests/switcher.rs` (10 tests, `egui_kittest` piloté par AccessKit, `CommandSender::probe`) |
| Ajouter : caméra listée → `AddInput { Capture }` nommé ; Vidéo… / Image… → demande de fichier, aucune commande avant le choix | `switcher::add_menu_capture_devices_and_files` |
| GStreamer absent : avertissement, Caméra et Vidéo désactivés, Image possible | `switcher::without_gstreamer_capture_and_video_are_disabled` |
| Contrôles vidéo : Lecture / Pause selon l'état, Début, position (une `SetPosition`), temps affiché | `switcher::video_controls` |
| Raccourcis ignorés quand un champ texte a le focus | `switcher::double_click_opens_input_settings_and_typing_does_not_trigger_shortcuts` (vérifié : échoue si la protection est retirée) |
| L'UI reflète un nouvel état au plus une frame UI après sa publication | `switcher::ui_follows_the_new_state_on_the_next_frame` |
| Tally conforme, y compris pendant une transition et à la T-Bar | `tally::tests::red_green_and_both_red_during_a_transition` |
| Chaque widget a un nom accessible | contrôle automatique d'`egui_kittest` dans chaque test |
| *(Phase 2)* Enregistrer, Streamer, FTB, Sorties (Démarrer / Appliquer / Arrêter / Supprimer, dossier, destination ajoutée) émettent la bonne `Command` (A11) | `switcher::record_and_stream_buttons`, `ftb_button`, `output_settings_start_stop_and_remove`, `a_stream_destination_is_added_with_its_key_hidden` |
| *(Phase 2)* **B13** côté UI : la clé tapée n'apparaît ni en libellé ni en valeur | `switcher::a_stream_destination_is_added_with_its_key_hidden` |
| *(Phase 2)* **B15** côté UI : état, encodeur, durée, débit, taille, envoyées / perdues, file, reconnexions | `switcher::output_statistics_show_every_figure` |
| *(Phase 2, étape 8)* Plein écran : ajout sur le 2ᵉ écran, choix de l'écran, Démarrer (réglages d'abord), Arrêter ; avertissements écran absent, écran unique, fréquence | `switcher::fullscreen_output_screen_choice_start_and_stop`, `fullscreen_output_warns_about_its_screen`, `fullscreen::tests` (4 tests : écran par nom, saccades, images sautées, proportions) |
| *(Phase 2, étape 8)* **B12** : plein écran réel sur un écran secondaire | checklist `docs/manual-tests/phase2-outputs.md` |
| *(Phase 3, étape 4)* Mélangeur : Muet, Solo, envois, Suit l'image, Muet des bus, AFL / PFL, décalage, faders (glissement jusqu'à −∞, double-clic 0 dB), bus d'une sortie (figé en marche) émettent la bonne `Command` (A11, **C13** côté UI) | `switcher::{mixer_strip_buttons_send_their_commands, faders_send_their_level_and_double_click_goes_back_to_zero, the_delay_of_an_input_is_sent, each_output_chooses_its_bus_while_stopped}`, `mixer::tests::fader_law_and_texts` |
| *(Phase 3, étape 6)* Input SRT ajouté depuis le menu, phrase de passe jamais affichée, rien avant « Ajouter » | `switcher::an_srt_input_is_added_with_its_passphrase_hidden` |
| *(Phase 3, étape 5)* **C12** côté UI : micro ajouté depuis le menu, vignette son seul, périphérique du casque choisi, état du casque | `switcher::{a_microphone_is_added_from_the_menu, a_sound_only_card, the_headphones_device_is_chosen_and_its_trouble_shown}` |
| *(Phase 3, étape 4)* **C7** côté UI : les vumètres affichent crête et RMS mesurés, « pas de son » sinon | `switcher::meters_show_the_levels` |
| Utilisation réelle : chaque type d'input, Quick Play, Cut, 4 boutons, T-Bar, contrôles vidéo, à la souris et au clavier ; sélecteur de fichier natif (Linux, Windows) | checklist `docs/manual-tests/phase1-inputs.md` |

## Barre de projet (Phase 5, ADR 0013)
En haut à gauche, comme chez la référence : **Nouveau**, **Ouvrir** (menu : « Ouvrir un
projet… » et les projets récents), **Sauvegarder**, **Sauvegarder sous**, **Dernier** (menu :
les sauvegardes automatiques, « il y a 3 min »), puis le nom du projet (« Sans titre »),
suivi de « • » s'il a des changements non sauvegardés. « Sauvegarder », pas « Enregistrer » :
« Enregistrer » est l'enregistrement vidéo, dans la barre du bas.
- Remplacer l'émission (Nouveau, Ouvrir, Dernier) demande confirmation si elle a des
  changements non sauvegardés ou si des sorties tournent (elles sont nommées, puis arrêtées
  avant le chargement) ; sauvegarder ne demande rien.
- Les fichiers sont lus et écrits sur des threads à part : l'UI continue de dessiner.
- Ce qu'un projet n'a pas pu charger s'affiche dans une fenêtre (quoi, pourquoi) ; les
  nouvelles (sauvegardé, ouverture impossible) dans la barre du haut.

## MultiView et plein écran (Phase 5, ADR 0014)
- **Sorties** : jusqu'à deux plein écran, chacun sur son écran, avec « Montre » : Program après
  FTB, Preview ou MultiView.
- **Réglages → MultiView** : disposition (Preview / Program + 8, + 14, + 2, ou + 8 sans titres
  ni vumètres), titres sous les images, nom de l'input sur la Preview et le Program, ordre des
  cases (« Automatique » : les inputs dans l'ordre ; « Vide » ; ou un input choisi, gardé par sa
  clé). Gardé dans le projet.

## Replay et ISO (Phase 6, étape 7, `phase-6.md` F9)
- **Replay** (barre du bas, à côté de « Mélangeur ») : le panneau Replay prend la zone du
  mélangeur, comme un onglet (l'un ou l'autre). De haut en bas :
  - « Enregistrer le replay » / « REC replay » (rouge), le résumé (caméras, minutes gardées ;
    en orange s'il manque le dossier ou les caméras : le bouton ouvre alors les réglages), la
    roue « Réglages du replay » ; un enregistreur arrêté sur erreur (disque plein) en orange ;
  - « −5 s », « −10 s », « Entrée » (bleu tant que l'événement est ouvert), « Sortie »,
    « Annuler », puis **« Rejouer »** (rouge pendant un « Rejouer » en cours). Les marques
    attendent que le replay enregistre ;
  - image précédente, lecture / pause, image suivante, arrière, vitesses 25 / 50 / 75 / 100 %
    et curseur 0–100 % ;
  - « Angle : » un bouton par caméra du replay (l'angle montré, changé au même moment) ;
  - la liste des événements, le plus récent en haut : n°, durée, angle (« Par défaut » ou une
    caméra), vitesse (« Lecteur » ou un préréglage), commentaire (envoyé quand on quitte le
    champ), lire (vitesse du lecteur), rejouer (à l'antenne et retour), supprimer.
- **Molette** sur le panneau ou le mini-panneau : Maj = vitesse (5 % par cran), Ctrl = image
  par image, Alt = seconde par seconde (une seconde de la caméra montrée, la cadence maître
  tant qu'elle n'est pas connue) ; seule, elle fait défiler.
- **Mini-panneau** à côté de la carte de Replay A : enregistrer, « −5 s » / « −10 s »,
  « Rejouer », « Vitesse 50 % » (celle du « Rejouer »).
- **Ajouter → Replay A** (une fois) ; sans Replay A, le panneau le propose. Replay A est noir
  tant qu'aucun événement n'est joué.
- **Réglages du replay** : dossier de session (SSD dédié conseillé), minutes gardées, débit par
  caméra (figés pendant l'enregistrement), caméras (8 au plus, parmi les caméras, vidéos et
  flux), vitesse et bouton de transition du « Rejouer ». « Appliquer » / « Annuler ».
- **ISO** (barre du bas, après « Enregistrer », façon MultiCorder) : un clic démarre ou arrête
  (« ISO (n) » en rouge) ; sans input choisi, ou par sa roue, la fenêtre « Enregistrement
  ISO » : les inputs cochés, le dossier (celui des enregistrements par défaut), « Nouveau
  fichier toutes les *n* min », « Démarrer l'ISO » / « Arrêter l'ISO ».
- Tout est gardé dans le projet (`ProjectSnapshot::replay`), sauf les événements (ils
  appartiennent à l'enregistrement d'une session). Pas de chargement de projet pendant que le
  replay ou l'ISO enregistrent.
- **Statistiques** : pour Replay A, les images montrées, décodées en retard, ticks manqués,
  illisibles.
- Les cartes d'input passent à la ligne avant de déborder sous le panneau de droite.

## Son d'une caméra (2026-11-13)
Réglages d'un input de capture : « Son de la caméra », liste déroulante « Aucun » + les
périphériques audio vus par `vma-io` ; un périphérique choisi qui n'est plus branché est
montré par son identifiant suivi de « (absent) ». Un choix envoie `SetCaptureAudio`. Test :
`switcher::a_camera_takes_the_sound_of_an_audio_device`.

## Caméras PTZ (Phase 7A, ADR 0018)
Dans les réglages d'un input caméra, SRT ou NDI® (ou d'un input virtuel), section
« Caméra PTZ » :
- **Adresse** : protocole (« VISCA over IP (UDP) », port 52381 par défaut ; « VISCA (TCP) »,
  5678), adresse, port ; « Connecter » (puis « Appliquer » quand l'adresse change) envoie
  `SetPtzCamera` ; « Retirer la PTZ » l'envoie avec `None` (les inputs virtuels partent avec
  elle). L'état : « Connexion… », « Connectée », « Injoignable : raison », et la dernière
  commande refusée ou écartée.
- **Pavé** de 8 flèches **maintenues** : `Ptz Move` à l'appui, `Move Stop` au relâchement ;
  « Origine » au centre. « Zoom avant / arrière » et mise au point « Plus loin / Plus près »
  de même (arrêt au relâchement) ; « Auto », « Manuelle », « Une fois ». Curseur
  « Vitesse » 1–100 (50 par défaut), pour les mouvements suivants. Un mouvement encore
  maintenu quand la fenêtre se ferme est arrêté.
- **Préréglages 1–16** (en gras : ceux enregistrés depuis VMA) : un clic rappelle ; si la
  caméra est à l'antenne, « Caméra à l'antenne : aller au préréglage n ? » avec « Déplacer
  quand même » (rappel confirmé) ou « Annuler ». « Enregistrer la position » : le prochain
  préréglage cliqué prend la position actuelle.
- **« Nouvel input virtuel »** : enregistre la position dans le premier préréglage qu'aucun
  input virtuel de la caméra n'utilise, et ajoute l'input `PtzView` nommé « *caméra* *n* ».
  Dans les réglages d'un input virtuel : sa caméra, son préréglage, « Mettre à jour la
  position », et les mêmes commandes.
- **Sous la Preview**, quand un input virtuel y attend parce que sa caméra est à l'antenne
  (`State::ptz_held`) : « Caméra à l'antenne » et « Déplacer la caméra » (rappel confirmé).
- **Tranche de l'input** : « PTZ » en vert (connectée), orange (injoignable, raison au
  survol), gris (connexion).
- Vignettes, MultiView, Preview et Program montrent pour un input virtuel l'image de sa
  caméra.
- Tests : `switcher::{a_camera_becomes_ptz_in_its_settings,
  the_ptz_controls_send_their_commands, a_camera_on_air_moves_only_once_confirmed}`.

## Raccourcis clavier (Phase 5, étape 11, [`raccourcis.md`](raccourcis.md))
- **Réglages → Raccourcis clavier…** ouvre la fenêtre « Raccourcis clavier » (à la place de
  Réglages, elle est large). En haut : « Globaux (gardés sur cette machine) » ou « Du projet
  (enregistrés avec lui) ». La liste : touches (« Ctrl+Maj+F1 »), fonction (son libellé et son
  nom dans l'API), input et valeur, « remplacé par un raccourci du projet » pour un global
  caché ; par ligne « Modifier », « Monter », « Descendre », « Supprimer ».
- « Ajouter un raccourci », « Exporter… », « Importer… » (remplace ceux des mêmes touches),
  « Raccourcis de départ » (globaux : 1–9, Espace, Entrée).
- **Éditeur** : « Trouver… » puis la touche (Échap annule) ; liste « Fonction » groupée par
  catégorie ; « Input » (un input du spectacle, par sa clé, ou « Suivre le numéro ») ;
  « Valeur » (avec ce qu'elle contient) ; « Durée » pour le Fondu ; « Enregistrer le
  raccourci » grisé tant qu'il manque la touche ou un paramètre ; « Touche déjà utilisée
  par : … » sans l'interdire.
- **Déclenchement** : à l'appui (pas la répétition du clavier), pas pendant une saisie de
  texte ni une capture ; les raccourcis du projet d'une touche, sinon les globaux, dans leur
  ordre ; une fonction refusée s'affiche dans la barre de messages (« Raccourci F1 : … »),
  sauf un numéro d'input vide (comme les touches 1–9 l'ont toujours fait).
- Tests : `switcher::{keyboard_shortcuts, a_shortcut_is_added_and_runs_its_function,
  functions_on_one_key_run_in_the_list_order, the_projects_shortcut_wins_over_the_global_one,
  a_held_key_runs_once, shortcuts_are_exported_and_imported}`,
  `double_click_opens_input_settings_and_typing_does_not_trigger_shortcuts`.

## Automates (Phase 7C, ADR 0020)
- **Bouton « Automate »** (icône robot), toujours visible en haut à droite, à gauche de
  « Réglages » : bascule `SetAutomation`. Coupé à chaque démarrage. Survol : ce qu'il fait et
  les automates connectés (« Aucun automate connecté » sinon).
- Pendant une reprise en main, à côté du bouton, en orange : « Vous avez la main : 12 s »
  (compte à rebours d'après `automation.held_until_ms`, redessiné toutes les 250 ms).
- **Réglages → Automates** : « Après un geste de commutation, les automates attendent »
  (1 à 600 s, `SetAutomationHold`), puis la liste des automates connectés.
- Test : `switcher::the_automate_button_and_its_settings`.

## Titres natifs (Phase 8A, étape 6, ADR 0021)
- **Ajouter → Titre** : les modèles fournis (Bandeau, Titre, Chrono, Bandeau défilant, Lieu et
  date, Logo d'angle), puis « Mes modèles » (les `.json` de Documents/VMA/Titres, relus toutes
  les 2 s quand le menu est ouvert), puis « Fichier de modèle… ».
- **Réglages de l'input** d'un titre : le modèle ; ce qui n'a pas pu être dessiné (« Non
  dessiné : … », couleur d'alerte) ; chaque champ selon son type (texte, couleur avec alpha,
  image « Choisir… » / « Retirer ») ; **« En direct »** (coché : chaque frappe part à l'antenne ;
  décoché : « Mettre à jour » envoie tout, « Annuler » oublie) ; « Valeurs par défaut ».
- **Préréglages** : liste, précédent / suivant (en boucle), « Nouveau préréglage » (avec un
  nom), « Remplacer », « Supprimer », « Importer CSV… » / « Exporter CSV… » (colonne
  « Préréglage » puis une par champ ; `,` ou `;`, comme l'écrit un tableur ; une case vide
  laisse la valeur du modèle).
- **Chronos** du modèle : durée (`m:ss`, `h:mm:ss`, dixièmes) et « Régler », « Démarrer » /
  « Arrêter », « Remettre », −1 s / +1 s, « Monte » (décoché : compte à rebours).
- **Animation** « Entrée » / « Sortie » (jouées d'elles-mêmes avec les overlays), **Position**
  x / y en pixels du modèle et **Taille** en %, « Remettre ».
- Tests : `switcher::{titles_are_added_from_the_menu, a_title_is_edited_in_its_settings}`,
  `title_settings::tests::*` (CSV aller-retour, durées).
- **Source de données** (étape 8) : « Fichier… » (CSV, tableur, JSON, XML, RSS, texte) ou
  « ou l'adresse » (http(s), lien Google Sheets) puis « Lire l'adresse » ; ensuite : le lieu,
  « Changer de fichier… », « Retirer la source », ce qui a été lu (« n ligne(s), m colonne(s) »)
  ou l'erreur (couleur d'alerte) ; format (Automatique…), « 1re ligne : noms des colonnes »,
  feuille (tableur), éléments (XML) ; la colonne de chaque champ ; la ligne (précédente /
  suivante, numéro, « sur n ») ; « Avance automatique toutes les n s », « En boucle » ; « Relue
  toutes les n s » (adresses). Test : `switcher::a_title_follows_a_data_source`.
