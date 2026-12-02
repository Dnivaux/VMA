# Test manuel — Raccourcis clavier (Phase 5, étape 11)

**But** : vérifier sur un vrai clavier ce que les tests d'UI simulent : la capture des touches
(AZERTY, pavé numérique, touches de fonction), Ctrl / Maj / Alt, la saisie de texte, la
sauvegarde. Spec [`raccourcis.md`](../specs/raccourcis.md), critère E14.

À faire en build release (`cargo run --release`) ou avec le paquet Windows, avec le clavier
de l'opératrice. Noter ce qui a été vu, surtout ce qui surprend.

## Matériel
- [ ] Machine : `…` (Linux / Windows) ; clavier : `…` (AZERTY, QWERTY, portable, pavé
  numérique)

## Départ
- [ ] Premier lancement (ou sans `shortcuts` dans `settings.json`) : 1 à 9 mettent l'input en
  Preview, Espace fait un Cut, Entrée la transition 1, comme avant. Noter si les chiffres de
  la rangée du haut marchent **sans** Maj sur un clavier AZERTY : `…`
- [ ] Les chiffres du pavé numérique : noter s'ils font la même chose : `…`

## Éditeur
- [ ] Réglages → « Raccourcis clavier… » : la fenêtre s'ouvre à la place de Réglages, avec
  les 11 raccourcis de départ.
- [ ] « Ajouter un raccourci », « Trouver… », Ctrl+F1 : « Ctrl+F1 » s'affiche. Fonction
  « Overlay 1 : entrer l'input », un input ; « Enregistrer le raccourci ». Fermer la
  fenêtre ; Ctrl+F1 entre l'input dans l'overlay 1.
- [ ] Une lettre seule (par exemple « M » → « Son de l'input : basculer » sur un micro) ;
  Maj+M, Alt+M : des touches différentes.
- [ ] Deux fonctions sur une touche (Preview d'un input, puis Cut) : elles partent dans
  l'ordre ; « Monter » / « Descendre » change l'ordre.
- [ ] Taper le nom d'un input avec des chiffres et des espaces : aucun raccourci ne part.
- [ ] Maintenir Espace enfoncée 2 s : un seul Cut.
- [ ] Échap pendant « Trouver… » : la capture s'arrête, la touche d'avant reste.

## Projet, réglages, fichiers
- [ ] « Du projet » : un raccourci sur Espace (par exemple le Fondu au noir). Espace fait le
  fondu, pas le Cut global ; dans « Globaux », la ligne d'Espace dit « remplacé par un
  raccourci du projet ». Enregistrer le projet, le rouvrir : le raccourci du projet est là.
- [ ] Quitter VMA et le relancer : les raccourcis globaux changés sont gardés.
- [ ] « Exporter… », puis « Raccourcis de départ », puis « Importer… » du fichier : les
  raccourcis exportés reviennent.
- [ ] Un raccourci dont la fonction est refusée (« Plein écran » sans sortie plein écran) :
  « Raccourci … : … » dans la barre de messages.

## Le direct n'en souffre pas
- [ ] Statistiques : 0 image manquée, 0 répétée pendant tout le test.
