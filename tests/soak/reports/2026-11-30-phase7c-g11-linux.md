# Rapport de soak (calme) — 2026-11-30 18:27 UTC

**Verdict : ✅ RÉUSSI (0 image manquée, 0 image répétée ; inputs sans perte, à leur cadence, latence ≤ 2 images)**

## Configuration
| Paramètre | Valeur |
|---|---|
| Commande | `vma --soak 1200 --inputs 2 --auto-load --report tests/soak/reports/2026-11-30-phase7c-g11-linux.md` |
| Mode | calme |
| OS | linux (x86_64) |
| Adaptateur GPU | NVIDIA GeForce RTX 5090 · Vulkan · DiscreteGpu |
| Cadence · résolution | 50p · 1920x1080 |
| Marge d'attente active | 1.000 ms |
| Priorité du rendu · des threads de cadence | normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) · normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) (7 threads) |
| Durée demandée · réelle | 1200 s · 1200.0 s |

## Program (thread de rendu)
| Mesure | Valeur |
|---|---|
| Ticks | 60003 (attendu ≈ 60000) |
| **Images manquées (horloge)** | **0** |
| **Images répétées (GPU saturé)** | **0** |
| Images rendues | 60003 |
| Erreurs GPU | 0 |
| GPU perdu | non |
| Retard au réveil p50 · p99 · p99,9 · max | 0.000 ms · 0.000 ms · 0.003 ms · 0.175 ms |

Percentiles : borne haute de leur classe d'histogramme (≈ 6 %), sur 60003 réveils.

### Temps CPU de rendu par tick
Thread de rendu, hors exécution GPU ; budget d'un tick : 20.000 ms. Le tick complet compte aussi le séquenceur et la prise des images des inputs.

| Phase | p50 | p99 | p99,9 | max |
|---|---|---|---|---|
| **Tick complet** | 0.180 ms | 0.410 ms | 0.786 ms | 3.426 ms |
| `device.poll` | 0.016 ms | 0.035 ms | 0.188 ms | 0.268 ms |
| Encodage (uniforms compris) | 0.139 ms | 0.213 ms | 0.360 ms | 3.381 ms |
| `queue.submit` | 0.024 ms | 0.102 ms | 0.508 ms | 1.003 ms |

Sur 60003 ticks rendus.

### Temps GPU de rendu par tick
Horodatages GPU au début et à la fin des commandes du tick (transferts des inputs, mélangeurs, étage de sortie, vignettes, MultiView ; ni la fenêtre ni les encodeurs). Budget d'un tick : 20.000 ms.

| p50 | p99 | p99,9 | max | Ticks mesurés |
|---|---|---|---|---|
| 0.983 ms | 2.884 ms | 4.719 ms | 5.263 ms | 60002 |

## Inputs
0 transitions automatiques (une toutes les 4 s, Fade 0,5 s puis Cut). Latence : publication de l'image → tick qui la prend ; limite A10 : 2 images (40.0 ms).

| Input | Format | Reçues / s (nominal) | Sautées | Répétées | Upload occupé | Latence p50 · p99 · max | Pertes de signal |
|---|---|---|---|---|---|---|---|
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 10.486 ms · 13.107 ms · 14.750 ms | 0 |
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 11.010 ms · 13.107 ms · 14.777 ms | 0 |
| Micro 1 | 320x180 NV12 | 49.99 (50p) | 0 | 0 | 0 | 10.486 ms · 11.486 ms · 11.486 ms | 0 |
| Micro 2 | 320x180 NV12 | 49.99 (50p) | 0 | 0 | 0 | 10.486 ms · 10.807 ms · 10.807 ms | 0 |
| Micro 3 | 320x180 NV12 | 49.99 (50p) | 0 | 0 | 0 | 10.486 ms · 11.010 ms · 11.297 ms | 0 |

Sautées : images remplacées avant d'être prises (source plus rapide que le maître) ; répétées : ticks sans image nouvelle (source plus lente). Les deux sont attendues quand les cadences diffèrent. Upload occupé : images perdues parce que le tampon de transfert de leur emplacement était encore utilisé par le GPU (ADR 0004, amendement 1) ; doit rester à 0.

## Audio (C14)
Mélange (`vma-audio`) : 60000 blocs, 0 ticks reconstruits, 0 ticks non transmis (file pleine), 0 échantillons de silence sur un trou ; échantillons envoyés en silence aux sorties faute de mélange à temps : 0.

| Input | Lu | Manquant depuis la chauffe | Écrasé | Reprises · sauts de latence | Cadence mesurée (avance attendue) |
|---|---|---|---|---|---|
| Micro 1 | 1199.8 s | 0 | 0 | 0 · 0 | +0.0 ppm (+0 ppm) |
| Micro 2 | 1199.8 s | 0 | 0 | 0 · 0 | +0.0 ppm (+0 ppm) |
| Micro 3 | 1199.8 s | 0 | 0 | 0 · 0 | +0.0 ppm (+0 ppm) |

Manquant : échantillons de la source pas encore arrivés quand le mélange les lit (lus comme du silence), comptés depuis la fin des 15 s de chauffe ; écrasé : arrivés mais remplacés avant d'être lus ; reprises : sauts de lecture de plus de 10 ms, chacun attendu avec un saut de la latence des images que le son suit (une image sautée ou répétée par une source qui dérive, un tampon de gigue recalé), pas au-delà. Cadence : celle de la source mesurée par le lecteur, rapportée à 48 kHz sur l'horloge commune.

## Automates (7C, G11)
Le réalisateur au son (`vma-auto`, par l'API native) avec trois caméras, une vue large et trois micros (sources de synchro, un bip par seconde) ; cycles de 32 s : micro 1, 2, 3, puis 1 et 2 ensemble (vue large attendue), silence. Un second automate suit les images (10 / s) dans le fichier partagé.

| Mesure | Valeur |
|---|---|
| Cycles | 37 |
| **Tours qui ont eu leur plan** avant leur fin | **149 sur 149** |
| Bon plan à l'antenne (temps parlé ; pour information : un bip par seconde) | 81.6 % (881 s sur 1080 s) |
| Changements de plan | 150 |
| **Plans plus courts que le minimum** | **0** |
| **Images publiées** | **11996 en 1200 s (10.00 / s ; ≥ 9 attendues)** |
| Lectures vérifiées (Program + chaque input) | 239 (0 fausses) |
| Commandes refusées | 0 |
| Durée | 1200 s |

Résultat : ✅

## UI (thread principal)
| Mesure | Valeur |
|---|---|
| Frames UI | 64659 |
| Rafraîchissement moyen | 53.9 Hz |
| Plus long blocage UI | 21.862 ms |
| Erreurs GPU des fenêtres | 0 |

Un blocage de l'UI (déplacement, minimisation) ne doit pas affecter le Program. Les erreurs GPU des fenêtres (thread principal) sont comptées à part de celles du Program, sur le GPU qu'ils partagent.


## Actions manuelles
_À compléter par l'opérateur (voir `docs/manual-tests/phase0-soak-hostile.md`) : déplacement à la souris, redimensionnement par le bord, autres._
