# Rapport de soak (calme) — 2026-11-29 14:07 UTC

**Verdict : ✅ RÉUSSI (0 image manquée, 0 image répétée ; inputs sans perte, à leur cadence, latence ≤ 2 images)**

## Configuration
| Paramètre | Valeur |
|---|---|
| Commande | `vma --soak 1200 --inputs 2 --guest-load --report tests/soak/reports/2026-11-29-phase7b-g11-linux.md` |
| Mode | calme |
| OS | linux (x86_64) |
| Adaptateur GPU | NVIDIA GeForce RTX 5090 · Vulkan · DiscreteGpu |
| Cadence · résolution | 50p · 1920x1080 |
| Marge d'attente active | 1.000 ms |
| Priorité du rendu · des threads de cadence | normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) · normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) (6 threads) |
| Durée demandée · réelle | 1200 s · 1200.0 s |

## Program (thread de rendu)
| Mesure | Valeur |
|---|---|
| Ticks | 60004 (attendu ≈ 60000) |
| **Images manquées (horloge)** | **0** |
| **Images répétées (GPU saturé)** | **0** |
| Images rendues | 60004 |
| Erreurs GPU | 0 |
| GPU perdu | non |
| Retard au réveil p50 · p99 · p99,9 · max | 0.000 ms · 0.000 ms · 0.000 ms · 0.209 ms |

Percentiles : borne haute de leur classe d'histogramme (≈ 6 %), sur 60004 réveils.

### Temps CPU de rendu par tick
Thread de rendu, hors exécution GPU ; budget d'un tick : 20.000 ms. Le tick complet compte aussi le séquenceur et la prise des images des inputs.

| Phase | p50 | p99 | p99,9 | max |
|---|---|---|---|---|
| **Tick complet** | 0.246 ms | 0.410 ms | 0.786 ms | 2.509 ms |
| `device.poll` | 0.018 ms | 0.028 ms | 0.188 ms | 0.268 ms |
| Encodage (uniforms compris) | 0.197 ms | 0.279 ms | 0.344 ms | 0.970 ms |
| `queue.submit` | 0.027 ms | 0.074 ms | 0.459 ms | 2.364 ms |
| dont étage de sortie (FTB, NV12, relecture) | 0.003 ms | 0.005 ms | 0.011 ms | 0.340 ms |

Sur 60004 ticks rendus.

### Temps GPU de rendu par tick
Horodatages GPU au début et à la fin des commandes du tick (transferts des inputs, mélangeurs, étage de sortie, vignettes, MultiView ; ni la fenêtre ni les encodeurs). Budget d'un tick : 20.000 ms.

| p50 | p99 | p99,9 | max | Ticks mesurés |
|---|---|---|---|---|
| 0.311 ms | 0.328 ms | 0.344 ms | 0.407 ms | 60003 |

## Inputs
299 transitions automatiques (une toutes les 4 s, Fade 0,5 s puis Cut). Latence : publication de l'image → tick qui la prend ; limite A10 : 2 images (40.0 ms).

| Input | Format | Reçues / s (nominal) | Sautées | Répétées | Upload occupé | Latence p50 · p99 · max | Pertes de signal |
|---|---|---|---|---|---|---|---|
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 10.486 ms · 13.631 ms · 13.717 ms | 0 |
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 10.486 ms · 13.539 ms · 13.539 ms | 0 |
| Invité 1 | 640x360 NV12 | 25.00 | 19 | 29977 | 0 | 9.961 ms · 10.174 ms · 10.174 ms | 0 |
| Invité 2 | 640x360 NV12 | 24.98 | 16 | 29956 | 0 | 9.961 ms · 10.199 ms · 10.199 ms | 0 |

Sautées : images remplacées avant d'être prises (source plus rapide que le maître) ; répétées : ticks sans image nouvelle (source plus lente). Les deux sont attendues quand les cadences diffèrent. Upload occupé : images perdues parce que le tampon de transfert de leur emplacement était encore utilisé par le GPU (ADR 0004, amendement 1) ; doit rester à 0.

## Audio (C14)
Mélange (`vma-audio`) : 60001 blocs, 0 ticks reconstruits, 0 ticks non transmis (file pleine), 0 échantillons de silence sur un trou ; échantillons envoyés en silence aux sorties faute de mélange à temps : 0.

| Input | Lu | Manquant depuis la chauffe | Écrasé | Reprises · sauts de latence | Cadence mesurée (avance attendue) |
|---|---|---|---|---|---|
| Invité 1 | 1199.0 s | 0 | 0 | 2 · 2 | +0.0 ppm |
| Invité 2 | 1198.2 s | 0 | 0 | 2 · 2 | +0.0 ppm |

Manquant : échantillons de la source pas encore arrivés quand le mélange les lit (lus comme du silence), comptés depuis la fin des 15 s de chauffe ; écrasé : arrivés mais remplacés avant d'être lus ; reprises : sauts de lecture de plus de 10 ms, chacun attendu avec un saut de la latence des images que le son suit (une image sautée ou répétée par une source qui dérive, un tampon de gigue recalé), pas au-delà. Cadence : celle de la source mesurée par le lecteur, rapportée à 48 kHz sur l'horloge commune.

## Invités (7B, G11)
Deux invités dans le processus, comme un navigateur : chacun son lien, une image mobile et sa tonalité (440 et 620 Hz) envoyées par WHIP, son retour reçu par WHEP, par le vrai serveur des invités (HTTPS, 127.0.0.1:8443, certificat auto-signé de VMA). Leur son ne suit pas l'image : tous deux toujours dans le mix. Toutes les 10 s, l'invité suivant en Preview (les transitions du soak le passent à l'antenne) et chaque retour vérifié : au moins 90 % des images de la cadence maître et des échantillons à 48 kHz, la tonalité de l'autre invité entendue, la sienne au moins 20 dB dessous (*mix-minus*, sur la dernière seconde reçue).

| Invité | Tonalité | Retour | Images reçues | Images/s (min) | Échantillons/s (min) | *Mix-minus* juste | Écart (min) | Input hors direct |
|---|---|---|---|---|---|---|---|---|
| 1 | 440 Hz | 1280×720 | 59653 | 50.0 (maître 50) | 47989 | 119 sur 119 | 35.8 dB | 0 |
| 2 | 620 Hz | 1280×720 | 59536 | 50.0 (maître 50) | 47989 | 119 sur 119 | 72.4 dB | 0 |

| Mesure | Valeur |
|---|---|
| Vérifications | 119 |
| Invités mis en Preview | 120 |
| Commandes refusées | 0 |
| Durée | 1200 s |
| **Résultat** | **réussi** |

## UI (thread principal)
| Mesure | Valeur |
|---|---|
| Frames UI | 69923 |
| Rafraîchissement moyen | 58.3 Hz |
| Plus long blocage UI | 31.693 ms |
| Erreurs GPU des fenêtres | 0 |

Un blocage de l'UI (déplacement, minimisation) ne doit pas affecter le Program. Les erreurs GPU des fenêtres (thread principal) sont comptées à part de celles du Program, sur le GPU qu'ils partagent.


## Actions manuelles
_À compléter par l'opérateur (voir `docs/manual-tests/phase0-soak-hostile.md`) : déplacement à la souris, redimensionnement par le bord, autres._
