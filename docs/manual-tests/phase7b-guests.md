# Test manuel — Invités à distance sur de vrais appareils (Phase 7B, étape 6)

**But** : vérifier sur de vrais téléphones et ordinateurs ce que la CI, l'essai avec Chromium
sans fenêtre et le soak G11 couvrent avec des clients de test. Points à regarder : le
certificat auto-signé, la caméra et le micro du navigateur, le réseau local, le retour et son
*mix-minus*, les coupures. Critères G6–G8 de [`phase-7.md`](../specs/phase-7.md), ADR 0019,
[`guests.md`](../specs/guests.md).

À faire en build release (`cargo run --release`, ou le paquet Windows). Pour chaque case,
noter ce qui a été vu, surtout quand ça ne va pas : les différences entre navigateurs ne se
voient qu'ici.

**Hors de ce test** : Internet. Sans tunnel HTTPS ni serveur TURN (ADR 0019, Q8), un invité
ne passe que par le réseau local.

## Matériel
- [x] Machine VMA : `…` (Linux / Windows), adresse sur le réseau local : `…`
- [x] Réseau : Wi-Fi / câble, même réseau pour tous les appareils (pas un réseau « invités »
  qui isole les appareils les uns des autres)
- [x] Téléphone Android, Chrome : modèle `Samsung S24 ultra`
- [x] iPhone ou iPad, Safari : modèle `iphone 13 mini`, version d'iOS '26'
- [x] Ordinateur, Firefox ou Chrome : `…`
- [x] OBS Studio 30 ou plus récent (sortie WHIP) : version `…`
- [ ] Un casque pour au moins un invité

## Préparer un invité
- [x] « Ajouter un input → Invité à distance » : l'input « Invité 1 » apparaît. Dans ses
  réglages (double-clic), section « Invité » : « En attente de l'invité ».
- [x] Le lien commence par `https://<adresse de la machine sur le réseau>:8443/invite/` ;
  ce n'est ni `127.0.0.1` ni une adresse d'une autre interface (VPN, Docker). Noter
  l'adresse affichée : `…`
- [x] « Copier le lien », puis l'envoyer au téléphone (message, courriel). 2026-12-02 :
  « le copier le lien ne fonctionne pas » → corrigé (la fenêtre n'avait pas le
  presse-papiers) ; à revoir : coller le lien ailleurs, il arrive entier.
- [x] « QR code » (demandé le 2026-12-02) : le code apparaît sous le lien ; l'appareil photo
  du téléphone le lit et propose d'ouvrir le lien. « QR code » de nouveau : il disparaît.
- [ ] Windows : au premier invité, le pare-feu demande d'autoriser VMA. Accepter pour les
  réseaux privés. Noter ce qui se passe si on refuse.
- [ ] Linux avec un pare-feu (ufw, firewalld) : rien ne s'affiche, le port 8443 est refusé
  sans bruit et la page ne s'ouvre pas sur le téléphone. L'ouvrir au réseau local, par
  exemple `sudo ufw allow from 192.168.1.0/24 to any port 8443 proto tcp`. Noter si l'image
  et le son passent ensuite sans ouvrir d'UDP.

## Rejoindre (à faire sur chaque navigateur)
- [x] Ouvrir le lien : le navigateur avertit que le certificat n'est pas reconnu. L'accepter,
  et noter le chemin : Chrome « Paramètres avancés → Continuer vers le site » ; Safari
  « Afficher les détails → visiter ce site web ». À la visite suivante, il ne demande plus.
- [x] Le navigateur demande la caméra et le micro : accepter. L'aperçu « Vous » montre la
  caméra, le vumètre bouge avec la voix, « Prêt. Vérifiez votre image et votre son, puis
  rejoignez. »
- [x] Choisir l'autre caméra (avant / arrière) et un autre micro s'il y en a : l'aperçu
  change.
- [x] « Rejoindre » : « En direct : vous êtes à l'émission. » en quelques secondes. Dans VMA,
  l'input passe à « Connecté », son image et son son arrivent (vumètre de sa tranche).
- [ ] « L'émission » (sur la page de l'invité : la seconde vidéo, sous « Vous » en portrait,
  à droite en paysage) montre le Program de VMA, avec son son : la mire tant que l'invité
  n'est qu'en Preview, l'invité lui-même une fois passé au Program. Noter s'il faut toucher
  l'écran pour entendre le son (règles de lecture automatique d'iOS).
  2026-12-02 : « je ne comprends pas trop pour l'instant la vidéo n'est que à gauche » —
  l'invité était en Preview (à gauche dans VMA), pas au Program ; le retour lui-même est
  vérifié dans un navigateur (`app/tests/guest_page.rs` : 1280×720, 50 images/s décodées).
- [x] Image dans VMA : orientation juste en portrait et en paysage, pas d'image figée.
  Noter la résolution et la cadence vues dans Statistiques : `en portait` (journal :
  720×1280, en partant de 180×320 puis par paliers en ≈ 25 s : la montée en débit de WebRTC)
- [ ] Synchro : les lèvres de l'invité avec sa voix, **dans VMA** : on regarde son image et on
  écoute VMA (casque de la machine VMA, ou PFL sur sa tranche). L'invité n'a pas besoin de
  casque pour ce point ; le plus simple : il tape dans ses mains devant le téléphone, le
  claquement doit tomber avec l'image. Le vumètre seul ne suffit pas.
  2026-12-02 : « faut que j'ai un casque c'est ça ? mais je vois dans les son que invité
  produit du son ».
- [ ] Délai aller-retour : l'invité passé au **Program**, il tape dans ses mains ; noter au
  bout de combien de temps il se voit dans « L'émission » (à l'œil : moins d'1/2 s, ≈ 1 s,
  plus) : `leger decalage`

## Le retour et son *mix-minus*
- [x] Avec un casque : l'invité **n'entend pas sa propre voix** dans le retour. Il entend
  les autres sources du mix (un fichier, un micro de VMA, l'autre invité).
- [ ] Deux invités en même temps (deux appareils, deux inputs) : chacun entend l'autre, pas
  lui-même. Les deux retours montrent le même Program.
- [ ] Sans casque (haut-parleur du téléphone) : l'autre invité et le Program n'ont pas
  d'écho de leur propre voix (annulation d'écho du navigateur). Noter ce qu'on entend. (j'entends qie les bip)
- [x] « Couper le micro » : plus de son de cet invité dans VMA, le bouton devient « Rétablir
  le micro » ; « Rétablir le micro » rend le son.
- [x] Changer de caméra pendant la session : l'image change dans VMA sans que l'input
  passe à « Déconnecté ».

## Coupures et départs
- [x] Couper le Wi-Fi du téléphone 10 s : la page affiche « Connexion perdue, nouvel
  essai… » ; VMA affiche « Déconnecté : en attente de son retour », signal perdu sur
  l'input. Remettre le Wi-Fi : retour tout seul en quelques secondes, sans rien toucher.
- [x] iPhone : verrouiller l'écran 30 s, ou passer à une autre app, puis revenir. Noter si
  l'image s'arrête et si la session reprend toute seule. (limage s'arrete mais reviens quand on reviens dessus)
- [x] « Quitter » : « Vous avez quitté l'émission. » ; l'input revient à « En attente de
  l'invité » tout de suite (pas après un délai).
- [ ] Fermer l'onglet sans « Quitter » : en quelques secondes, la vignette affiche
  « Signal perdu » (comme pour tout input qui tombe) et les réglages de l'invité
  « Déconnecté : en attente de son retour ». Rouvrir le lien : on peut rejoindre de nouveau.
  2026-12-02 : « il est écrit signal perdu pas déconnecté » (vignette) — attendu, la case
  disait mal où regarder.
- [x] Ouvrir le même lien dans un second onglet (ou un second appareil) pendant la session :
  le second ne prend pas la place du premier ; il réessaie toutes les 2 s, et entre quand
  le premier quitte.

## Liens
- [x] « Nouveau lien » pendant la session : l'invité est coupé aussitôt, sa page affiche
  « Ce lien n'est plus valable : demandez-en un nouveau. » et ne réessaie plus. L'ancien
  lien, rouvert, ne montre plus la page. Le nouveau lien marche.
- [x] « Révoquer » : de même ; « Aucun lien : révoqué » dans les réglages.
- [ ] Quatre invités : « Invité à distance » est grisé au-delà, avec « 4 invités au plus ».
- [x] Enregistrer le projet, quitter VMA, le rouvrir : les liens donnés marchent encore
  (`secrets.json`), et l'invité peut rejoindre.

## OBS (WHIP)
- [ ] OBS, « Paramètres → Stream » : service « WHIP », serveur
  `https://<adresse de la machine>:8443/whip`, jeton Bearer = la fin du lien (les 32
  caractères après `/invite/`). « Démarrer le streaming ».
- [ ] Noter si OBS accepte le certificat auto-signé de VMA. S'il refuse, noter le message,
  puis refaire avec un certificat fourni (section suivante).
- [ ] S'il passe : l'input est « Connecté », image et son d'OBS dans VMA, synchro des lèvres.
  « Arrêter le streaming » : l'input revient à « En attente de l'invité ».

## Certificat fourni
Il faut un vrai certificat pour un nom qui mène à la machine VMA sur le réseau (par exemple
un nom du domaine de l'opérateur, et une entrée DNS locale ou le fichier `hosts` des
appareils vers l'adresse de la machine).
- [x] Réglages → Invités à distance : « Certificat fourni », « Choisir… » le certificat
  (chaîne complète, PEM) et la clé ; « Nom dans les liens » : le nom du certificat ;
  « Appliquer au serveur des invités ». Le serveur est de nouveau « à l'écoute ».
- [x] Le lien de l'invité donne ce nom (`https://<nom>:8443/invite/…`), sans la note sur
  l'avertissement. Sur le téléphone, la page s'ouvre **sans avertissement** de certificat.
- [ ] OBS en WHIP avec `https://<nom>:8443/whip` : il se connecte.
- [x] Mauvais fichier (la clé d'un autre certificat, ou un fichier qui n'est pas du PEM) :
  « Serveur des invités non démarré : … » dans les réglages et dans ceux de l'invité.
  Revenir au « Certificat auto-signé de VMA » : le serveur repart.
- [x] Un invité en direct pendant « Appliquer » : il reste en direct.
- [x] Quitter VMA et le relancer : le réglage est gardé.

## Le direct n'en souffre pas
- [x] Pendant tout le test, Statistiques : 0 image manquée, 0 répétée au Program, même
  pendant les coupures et les départs.
- [x] Stream ou enregistrement en cours pendant un invité : pas de saut dans le fichier.

## API
- [x] `curl "http://127.0.0.1:8088/api/"` : l'invité est un input `type="VideoCall"`, avec
  `callConnected="True"` pendant la session et `"False"` hors session ; le lien n'apparaît
  nulle part.
  2026-12-02 : vu hors session : input 3 `type="VideoCall"`, `callConnected="False"`,
  `state="Paused"`, en Preview ; pas de lien dans la réponse.
- [ ] Companion, module de la référence : noter ce qu'il montre des inputs invités.
