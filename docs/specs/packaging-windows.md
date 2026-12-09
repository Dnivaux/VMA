# Paquet Windows d'essai

Demande du mainteneur (2026-11-11) : une version que la partenaire lance **par un double-clic**,
sans rien installer, pour à la fois regarder l'interface (checklist
[`observation-reference-interface.md`](../manual-tests/observation-reference-interface.md)) et
passer les soaks Windows reportés depuis la Phase 0 (A1 et A13 :
[`phase0-soak-hostile.md`](../manual-tests/phase0-soak-hostile.md), section Windows).
Le zip lui-même ne se met jamais à jour ; l'installeur qui se met à jour (Velopack) est fait
du même paquet : voir « Installeur et mises à jour » plus bas et l'ADR 0023.

## Fabrication
Workflow `windows-package.yml`, à la demande : `gh workflow run windows-package.yml`, puis
l'artefact **VMA-windows** du run (un zip, gardé 30 jours) est ce qu'on envoie.
1. GStreamer 1.26.11 officiel (action `.github/actions/gstreamer-windows`, la même que la CI).
2. `cargo build --release -p vma`.
3. [`packaging/windows/bundle.ps1`](../../packaging/windows/bundle.ps1) assemble le dossier
   dans la disposition de GStreamer (`bin`, `lib\gstreamer-1.0`, `libexec`), pour qu'il trouve
   ses plugins à côté de ses DLL :
   - plugins : tous ceux qui se chargent et dont la licence déclarée (`gst-inspect-1.0`) n'est
     **pas GPL** (BRIEF §2.6) ; la liste gardée et la liste écartée sont dans
     `Licences\LICENCES.txt` ;
   - DLL : la fermeture des imports (`dumpbin /dependents`) de `vma.exe`, du scanner et des
     plugins, prise dans `bin` de GStreamer ; le runtime Visual C++ (redistribuable) copié de
     System32 ; le reste est à Windows. Le paquet échoue si une DLL d'une bibliothèque GPL
     connue (x264, x265…) y entre ;
   - lanceurs, `LISEZMOI.txt`, licences (VMA, LGPL-2.1, MPL-2.0), la checklist et son image.
4. Contrôles : le GStreamer du paquet, **seul** (l'installé hors du PATH), a les éléments dont
   VMA se sert et n'a ni `x264enc` ni `x265enc` ; un soak de 5 s depuis le paquet (720p25, un
   input) doit aller au bout, input compris (images manquées tolérées : pas de GPU sur le
   runner).

## Ce que la testeuse a
| Fichier | Effet |
|---|---|
| `Ouvrir VMA.cmd` | VMA avec 4 mires en inputs ; journal des commandes et sortie de VMA dans `Rapports\` |
| `Test Windows - 40 min.cmd` | A1 (30 min, 1080p50, 4 sources, sans toucher), puis A13 (10 min, `--hostile`, actions à la souris décrites à l'écran) ; un rapport chacun, aux noms de `tests/soak/reports/` ; trois questions sur les actions faites, ajoutées au rapport A13 ; `machine-*.txt` (Windows, CPU, GPU et pilote, écran, secteur ou batterie, mode d'alimentation) ; pas de mise en veille pendant le test |
| `Test Windows - 1 h.cmd` | le soak d'1 h avant une version (`-Mode Long`) : 1080p50, 6 inputs, un enregistrement (effacé à la fin), `--match-load`, `--web-load` ; un rapport, `machine-*.txt`, pas de mise en veille |
| `Realisateur au son.cmd` | `bin\vma-auto.exe` (ADR 0020, construit avec `vma.exe`, sans DLL) avec `vma-auto.json` à côté du lanceur : au premier lancement, un exemple y est écrit (code 2), la fenêtre attend une touche |
| `LISEZMOI.txt` | débloquer le zip, extraire, SmartScreen, les trois usages, quoi renvoyer |

Le lanceur (`bin\launch.ps1`) ne prend que le GStreamer du paquet : ses plugins, son scanner
et un registre à part (`%LOCALAPPDATA%\VMA`), même si un GStreamer est installé.
Pas d'input HTML dans le paquet (`vma-html` : démarrage de CEF sous Windows non résolu,
Phase 4 étape 4).

## Installeur et mises à jour (ADR 0023)
`gh workflow run windows-package.yml -f version=0.1.0` : le même paquet, mêmes contrôles,
puis mis à plat (`vma.exe`, `vma-auto.exe` et les DLL à la racine ; `lib`, `libexec`,
`Licences`) et passé à `vpk` (Velopack, même version que la crate `velopack`) :
`vpk download github` (la version d'avant, pour le delta), `vpk pack` (`--packId VMA`,
`--mainExe vma.exe`), `vpk upload github --publish` sous l'étiquette `v0.1.0`. La Release
porte `VMA-win-Setup.exe` (installation par utilisateur dans `%LOCALAPPDATA%\VMA`, sans
administrateur), le paquet complet, le delta et `releases.win.json`.

Installé, `vma.exe` pose lui-même le GStreamer à côté de lui (pas de `launch.ps1`) ; au
démarrage, le thread `vma-update` cherche une version plus récente dans les Releases et la
télécharge ; elle est posée **à la fermeture de VMA** (ou par « Redémarrer et mettre à
jour », grisé pendant un enregistrement ou un stream). Pas de recherche pendant un soak, ni
avec `VMA_NO_UPDATE`, ni pour un VMA qui n'a pas été installé. Pas de signature : SmartScreen
avertit au premier `Setup.exe`.
