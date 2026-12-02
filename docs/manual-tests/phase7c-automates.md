# Test manuel — Le réalisateur au son sur de vraies voix (Phase 7C, étape 6)

**But** : vérifier avec de vrais micros et de vraies personnes ce que la CI (G10 sur des voix
synthétiques, essai de bout en bout contre l'API) et le soak G11 (sources de synchro qui
bipent) couvrent avec des sons de test. Points à regarder : les seuils sur de vraies voix et
un vrai bruit de fond, la diaphonie entre micros proches, les petites interjections, le
garde-fou du point de vue de l'opératrice. Critères G9–G10 de [`phase-7.md`](../specs/phase-7.md),
ADR 0020, [`api-native.md`](../specs/api-native.md) (`/automate`).

À faire en build release (`cargo run --release` et `cargo run --release -p vma-auto`), ou avec
le paquet Windows (« Ouvrir VMA », puis « Realisateur au son »). Pour chaque case, noter ce
qui a été vu, surtout quand ça ne va pas.

> **⏸ Reportée (2026-12-02, décision du mainteneur)** : pas encore le matériel (micros pour
> chaque personne, caméras). À faire dès qu'il est disponible ; d'ici là, G10 (voix
> synthétiques), l'essai de bout en bout contre l'API et le soak G11 couvrent seuls la 7C.

## Matériel
- [ ] Machine VMA : `…` (Linux / Windows)
- [ ] 2 ou 3 micros (USB, ou interface audio), un par personne : `…`
- [ ] Une caméra par personne et une vue large (ou, à défaut, des inputs couleur nommés
  comme des caméras) : `…`
- [ ] 2 ou 3 personnes qui parlent comme dans une émission

## Préparer
- [ ] Les micros en inputs (« Ajouter un input → Micro »), nommés « Micro 1 », « Micro 2 »… ;
  les caméras nommées « Caméra 1 »…, la vue large « Caméra large ».
- [ ] Les faders des micros réglés pour l'émission (voix équilibrées à l'oreille) : le
  réalisateur écoute les niveaux **après** fader.
- [ ] Premier lancement de `vma-auto` : il écrit `vma-auto.json` (exemple) et s'arrête (code
  2). Y mettre les noms ; relancer. Dans VMA, survoler « Automate » : « Connectés :
  Réalisateur au son ».
- [ ] Le bouton « Automate » est **coupé** au démarrage de VMA ; tant qu'il l'est, parler ne
  change rien à l'antenne.

## Le réalisateur au travail (« Automate » allumé)
- [ ] Chacun parle à son tour (tours de 5 à 15 s) : la caméra de celui qui parle passe à
  l'antenne en moins d'une seconde environ. Noter les tours manqués : `…`
- [ ] Deux personnes parlent en même temps plus d'une seconde et demie : la vue large.
- [ ] Un « oui », « hm » bref d'un auditeur pendant que l'autre parle : **pas** de
  changement de plan. Noter les fois où il y en a eu : `…`
- [ ] Une respiration, une courte pause entre deux phrases : le plan reste.
- [ ] Aucun plan ne dure moins de 3 s ; un monologue de plus de 20 s passe en vue large, puis
  revient sur la personne.
- [ ] Silence complet : le plan reste.
- [ ] Un bruit de fond fort et constant (ventilation, musique d'ambiance basse) ne fait pas
  passer un micro « muet » à l'antenne.
- [ ] Micros proches (diaphonie forte) : la bonne caméra quand même ? Noter la distance
  entre micros : `…`

## Le garde-fou (l'opératrice garde la main)
- [ ] Un clic sur une vignette (Preview), un Cut, une transition, la T-Bar, un overlay, le
  FTB, un replay : « Vous avez la main : 30 s » apparaît en orange à côté d'« Automate » et
  décompte ; pendant ce temps, l'automate ne commute pas, même si quelqu'un parle.
- [ ] À la fin du décompte, sans nouveau geste, l'automate reprend (à la prochaine voix).
- [ ] Bouger un fader, couper un micro, ouvrir les Réglages : **pas** de reprise en main.
- [ ] Réglages → Automates : la durée changée (par exemple 10 s) est prise au geste suivant,
  et gardée dans le projet sauvegardé.
- [ ] Couper « Automate » pendant une reprise en main : le décompte disparaît.
- [ ] Le module Companion (API compat) : un Cut depuis la surface de contrôle donne aussi la
  main à l'opératrice.

## Pannes
- [ ] Fermer la fenêtre de `vma-auto` : VMA continue sans rien perdre ; « Automate »
  survolé : « Aucun automate connecté ».
- [ ] Relancer `vma-auto` : il se reconnecte, sans rien toucher dans VMA.
- [ ] Fermer VMA puis le rouvrir avec `vma-auto` ouvert : `vma-auto` attend et se reconnecte
  (toutes les 2 s).
- [ ] Le journal (`logs/commands-*.jsonl`) montre les commandes de l'automate avec
  `"source":{"automate":…}` et `"by":"Réalisateur au son"`.

## Retour pour G10
- [ ] Si possible, enregistrer 3 à 5 minutes des micros (une piste par micro, avec l'accord des
  personnes) : elles pourront remplacer les voix synthétiques du test G10 pour régler les
  seuils. Ne pas les mettre dans le dépôt sans accord écrit.
