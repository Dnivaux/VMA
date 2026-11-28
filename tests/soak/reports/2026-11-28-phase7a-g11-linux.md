# Rapport de soak (calme) — 2026-11-28 09:45 UTC

**Verdict : ✅ RÉUSSI (0 image manquée, 0 image répétée ; inputs sans perte, à leur cadence, latence ≤ 2 images)**

## Configuration
| Paramètre | Valeur |
|---|---|
| Commande | `vma --soak 1200 --inputs 2 --ptz-load --report tests/soak/reports/2026-11-28-phase7a-g11-linux.md` |
| Mode | calme |
| OS | linux (x86_64) |
| Adaptateur GPU | NVIDIA GeForce RTX 5090 · Vulkan · DiscreteGpu |
| Cadence · résolution | 50p · 1920x1080 |
| Marge d'attente active | 1.000 ms |
| Priorité du rendu · des threads de cadence | normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) · normale : pas de droit au temps réel (RLIMIT_RTPRIO, ADR 0017) (4 threads) |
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
| Retard au réveil p50 · p99 · p99,9 · max | 0.000 ms · 0.000 ms · 0.001 ms · 0.216 ms |

Percentiles : borne haute de leur classe d'histogramme (≈ 6 %), sur 60003 réveils.

### Temps CPU de rendu par tick
Thread de rendu, hors exécution GPU ; budget d'un tick : 20.000 ms. Le tick complet compte aussi le séquenceur et la prise des images des inputs.

| Phase | p50 | p99 | p99,9 | max |
|---|---|---|---|---|
| **Tick complet** | 0.131 ms | 0.254 ms | 0.623 ms | 1.051 ms |
| `device.poll` | 0.013 ms | 0.029 ms | 0.070 ms | 0.220 ms |
| Encodage (uniforms compris) | 0.094 ms | 0.172 ms | 0.238 ms | 0.858 ms |
| `queue.submit` | 0.019 ms | 0.033 ms | 0.393 ms | 0.781 ms |

Sur 60003 ticks rendus.

### Temps GPU de rendu par tick
Horodatages GPU au début et à la fin des commandes du tick (transferts des inputs, mélangeurs, étage de sortie, vignettes, MultiView ; ni la fenêtre ni les encodeurs). Budget d'un tick : 20.000 ms.

| p50 | p99 | p99,9 | max | Ticks mesurés |
|---|---|---|---|---|
| 0.918 ms | 1.114 ms | 1.180 ms | 1.730 ms | 60002 |

## Inputs
0 transitions automatiques (une toutes les 4 s, Fade 0,5 s puis Cut). Latence : publication de l'image → tick qui la prend ; limite A10 : 2 images (40.0 ms).

| Input | Format | Reçues / s (nominal) | Sautées | Répétées | Upload occupé | Latence p50 · p99 · max | Pertes de signal |
|---|---|---|---|---|---|---|---|
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 10.486 ms · 12.059 ms · 14.043 ms | 0 |
| Synthétique 1920x1080 50p | 1920x1080 NV12 | 50.00 (50p) | 0 | 0 | 0 | 10.486 ms · 12.059 ms · 14.315 ms | 0 |

Sautées : images remplacées avant d'être prises (source plus rapide que le maître) ; répétées : ticks sans image nouvelle (source plus lente). Les deux sont attendues quand les cadences diffèrent. Upload occupé : images perdues parce que le tampon de transfert de leur emplacement était encore utilisé par le GPU (ADR 0004, amendement 1) ; doit rester à 0.

## Caméra PTZ (7A, G11)
Une caméra simulée (VISCA over IP, 127.0.0.1) et deux inputs virtuels ; toutes les 10 s : la caméra hors antenne, un input virtuel en Preview (son préréglage doit arriver, une fois, en moins de 1 s ; s'il y était déjà, retenu, il part quand la caméra quitte l'antenne), à l'antenne 3 s après, l'autre en Preview 5 s après (caméra à l'antenne : rien ne doit partir, le rappel est retenu), un pan de 500 ms à l'antenne.

| Mesure | Valeur |
|---|---|
| Cycles | 120 |
| **Rappels reçus** (caméra hors antenne) | **120 sur 120** |
| ↳ dont retenus au cycle d'avant, envoyés quand la caméra quitte l'antenne | 119 sur 119 |
| **Rappels retenus** (caméra à l'antenne) | **120 sur 120** |
| Rappels en trop | 0 |
| Pans à l'antenne | 120 |
| Caméra injoignable | 0 fois |
| Messages reçus par la caméra (sondes comprises) | 481 (0 erreurs de séquence) |
| Commandes refusées | 0 |
| Durée | 1200 s |
| **Résultat** | **réussi** |

## UI (thread principal)
| Mesure | Valeur |
|---|---|
| Frames UI | 64878 |
| Rafraîchissement moyen | 54.1 Hz |
| Plus long blocage UI | 34.775 ms |
| Erreurs GPU des fenêtres | 0 |

Un blocage de l'UI (déplacement, minimisation) ne doit pas affecter le Program. Les erreurs GPU des fenêtres (thread principal) sont comptées à part de celles du Program, sur le GPU qu'ils partagent.


## Actions manuelles
_À compléter par l'opérateur (voir `docs/manual-tests/phase0-soak-hostile.md`) : déplacement à la souris, redimensionnement par le bord, autres._
