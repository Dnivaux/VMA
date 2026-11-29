# Invités à distance — serveur, liens, inputs (Phase 7B, ADR 0019)

Spec de module des étapes 7B.3 et suivantes. Le pipeline d'un invité (`io-gst`, `guest.rs`)
est décrit dans [`io-gst.md`](io-gst.md) § « Phase 7B ».

## Input invité
- `InputSpec::Guest { token }` (`InputKind::Guest`) : image et son envoyés par WHIP, au plus
  **4 invités** (`MAX_GUESTS`, `Rejection::TooManyGuests`).
- **Lien** : `token` est un `Secret` de 128 bits aléatoires en hexadécimal (32 caractères,
  `new_guest_token`).
  - Il est écrit `***` partout : journal, état, `Debug`, logs.
  - Il est rangé dans `secrets.json` (« `guest | <nom>` »), jamais dans le projet.
  - Relu depuis un journal, le lien est perdu : il faut en donner un nouveau.
  - Deux invités n'ont jamais le même lien, et la comparaison se fait en temps constant
    (`State::guest_by_token`).
- **`SetGuestLink { input, token }`** :
  - un nouveau lien, ou aucun (vide : révoqué) ;
  - la session en cours s'arrête aussitôt (`IoRequest::GuestKick`), et l'ancien lien ne
    trouve plus personne ;
  - un invité muni du nouveau lien rappelle.
- **Guichets** : le moteur crée les `GuestDoors` et les passe à `vma-io` par l'`IoPort` ;
  `RenderEngine::guest_doors()` les donne à la signalisation. `vma-io` ouvre l'input sur son
  guichet et le ferme avec l'input.
- API compat : type `VideoCall`, à vérifier mot pour mot dans l'aide publique de la
  référence, avec le reste de la compat de 7B.

## Serveur des invités (`vma_api::guests`)
- **Écouteur** : un écouteur à part, sur le runtime de `vma-api`, port **8443** sur toutes
  les interfaces.
  - Il **n'écoute que tant qu'un invité a un lien**. Le dernier lien révoqué ferme le port,
    le suivant le rouvre.
  - Il démarre même avec `--no-api` : ce n'est pas une API de contrôle.
  - Son état est donné par `Api::guest_status()`.
- **HTTPS seulement** (rustls avec `ring`).
  - Par défaut, VMA fabrique un certificat auto-signé au premier usage et le garde dans son
    dossier de configuration (`guest-cert.pem`, et `guest-key.pem` lisible par son seul
    propriétaire). L'invité accepte l'avertissement de son navigateur une fois.
  - L'opérateur peut fournir le sien (`GuestTls::Provided`), dans **Réglages → Invités à
    distance** (`GuestSettings`, gardé dans `settings.json` avec les réglages des API) :
    - « Certificat auto-signé de VMA » (par défaut) ou « Certificat fourni » ;
    - le certificat (la chaîne complète en PEM, celui du serveur en premier) et sa clé
      privée (PEM), choisis dans un dialogue ; les deux sont nécessaires pour appliquer ;
    - « Nom dans les liens » : le nom pour lequel le certificat a été fait, qui mène à
      cette machine ; vide, les liens donnent l'adresse de cette machine ;
    - « Appliquer au serveur des invités » rouvre le serveur (et les API de contrôle, qui
      partagent son runtime) ; un invité en direct le reste, ses médias ne passent pas par
      ce serveur.
  - Un certificat illisible, ou une clé qui n'est pas la sienne : le serveur ne démarre
    pas, et la raison s'affiche dans ces réglages et dans ceux de chaque invité (« Serveur
    des invités non démarré : … »).
  - Une poignée de main TLS se fait sur sa propre tâche, 10 s au plus : un client lent ne
    retient pas les autres.
- **Routes** (RFC 9725, sans trickle ICE) :

  | Requête | Réponse |
  |---|---|
  | `POST /whip/<lien>`, ou `POST /whip` avec `Authorization: Bearer <lien>` (logiciels d'émission), corps `application/sdp` (64 Kio au plus) | `201` avec la réponse SDP et `Location: /whip/<lien>/<session>` ; `409` si une session vit déjà ; `404` si le lien est inconnu ou révoqué ; `400` si l'offre ne peut pas être servie (avec la raison) ; `415` si le corps n'est pas du SDP ; `503` si l'input n'est pas encore ouvert ou si la réponse tarde (12 s) |
  | `DELETE /whip/<lien>/<session>` | `200`, l'invité part ; `404` si la session est inconnue |
  | `PATCH` | `405` |
  | `POST /whep/<lien>` (ou `POST /whep` avec le lien en Bearer), puis `DELETE /whep/<lien>/<session>` | le retour de l'invité (Program et *mix-minus*), avec les mêmes réponses et son propre guichet : l'invité envoie et reçoit en même temps |
- **Logs** : par input et par numéro de session, **jamais avec le lien**.

## Page de l'invité et interface (étape 7B.5)
- **Page** (`vma-api` `guest_page/`, embarquée, en français) : `GET /invite/<lien>`, `404`
  pour un lien inconnu ou révoqué.
  - En-têtes stricts : seulement ce serveur (CSP), aucun référent (le lien ne part pas
    ailleurs), rien en cache, caméra et micro pour cette page seulement.
  - L'invité voit l'aperçu de sa caméra et un vumètre de son micro, et choisit la caméra et
    le micro.
  - « Rejoindre » ouvre l'envoi (WHIP) puis le retour (WHEP), et l'émission s'affiche avec
    son son. On a ensuite « Couper le micro » et « Quitter » (`DELETE` des deux sessions).
  - Annulation d'écho, réduction du bruit et gain automatique du navigateur sont actifs :
    le micro ne renvoie pas le retour.
  - Une coupure (ICE `failed`, `disconnected` plus de 3 s, `409`, `503`) fait rappeler
    toutes les 2 s jusqu'à « Quitter ». Un lien révoqué (`404`) le dit et s'arrête.
  - Changer de caméra ou de micro en cours de session remplace la piste, sans couper la
    session.
  - `#rejoindre` à la fin du lien rejoint tout de suite (ordinateur sans personne devant,
    tests).
- **Interface** :
  - « Ajouter un input → Invité à distance » (grisé au-delà de 4) crée l'input « Invité
    N » avec son lien.
  - Dans les réglages de l'input, la section « Invité » donne :
    - son état : en attente, connecté, ou déconnecté (en attente de son retour) ;
    - le lien `https://<adresse de cette machine>:<port>/invite/<lien>` et « Copier le
      lien », avec une note sur l'avertissement de certificat à accepter une fois ;
    - « Nouveau lien » et « Révoquer » ;
    - l'état du serveur des invités, s'il n'a pas démarré.
  - L'adresse est celle par laquelle cette machine joint le réseau : l'extrémité locale
    d'un socket UDP « connecté », sans rien envoyer.
- **API compat** : `type="VideoCall"` et `callConnected="True|False"`, tels qu'un exemple
  XML public du forum des utilisateurs de la référence les montre. Ils ne sont pas dans son
  aide.

## Retour vers l'invité (étape 7B.4, `io-gst` `guest_return.rs`)
- **Ce que l'invité reçoit** : par WHEP, le **Program en 1280×720** et son ***mix-minus***
  (le Master sans sa voix, ADR 0007, amendement du 2026-11-28).
- **Image** :
  - un seul consommateur de l'`OutputHub`, sur une case réservée (`OutputId(u32::MAX)`),
    tant qu'une session vit ;
  - l'image est **encodée une fois par codec**, quel que soit le nombre d'invités. En H264,
    par l'échelle d'encodeurs (matériel d'abord), en contrainte de base (« constrained
    baseline »), à 2,5 Mbit/s constants, sans images B, avec une image clé toutes les 2 s et
    à chaque demande (nouvelle session, PLI ; toutes les 500 ms au plus). En VP8 logiciel
    pour un lecteur qui ne prend pas H264 ;
  - l'encodeur ne démarre que si une session en a besoin, et s'arrête avec la dernière.
- **Sessions** : un pipeline par session (`appsrc` → payloader → `webrtcbin`, et le
  *mix-minus* → Opus), négocié comme l'offre d'un invité, en émission, avec les numéros de
  payload de l'offre.
  - Une session qui tombe ne touche pas les autres.
  - Ses temps partent de sa première image clé, dans le repère des échantillons sonores.
    L'image entre datée depuis l'image 0, et le décalage de 1000 h que l'encodeur ajoute
    est mesuré une fois, puis retiré.
- **Fin** : départ (`DELETE`), échec ICE, input retiré, ou lien changé (`GuestKick`
  arrête aussi le retour).

## Critères (étape 7B.3)
| Critère | Test | Statut |
|---|---|---|
| Lien : 128 bits en hexadécimal, un par invité, 4 invités au plus, trouvé par lui seul | `engine` `guest::tests::{a_new_link_is_128_random_bits_in_hexadecimal, four_guests_each_found_by_its_own_link}` | CI |
| **G8** : un nouveau lien, ou aucun, révoque l'ancien et arrête la session | `engine` `guest::tests::a_new_link_or_none_revokes_the_old_one_at_once` ; `vma-api` `guests::a_revoked_link_answers_nothing_and_the_server_closes_without_links` | CI |
| **G8** : le lien n'est jamais écrit en clair (journal, état, `Debug`), ni dans le projet | `engine` `guest::tests::a_link_is_never_written_in_clear` ; `project` `a_guest_link_is_kept_with_the_keys_not_in_the_project` | CI |
| Serveur : HTTPS (certificat auto-signé gardé, clé privée), écoute seulement tant qu'un lien existe ; offre → `201` + SDP + `Location`, une session à la fois (`409`), `DELETE`, `404`, `405`, Bearer, `415` | `vma-api` `guests::*` | CI |
| Retour par le même lien : `POST /whep` (lien ou Bearer) → `201`, sa propre session (`409` tant qu'elle vit), `DELETE` ; l'envoi et le retour en même temps | `vma-api` `guests::the_return_is_asked_for_through_the_same_link` | CI |
| **G6** : un invité (client WHIP de test, VP8 + Opus à 25p) est synchro à une image près dans un enregistrement du Program : 0 à 1,8 ms en moyenne sur 6 essais (machine de dev) | `io-gst` `outputs::tests::a_guest_is_in_sync_to_a_frame` | CI (Linux ; Windows : ignoré, comme C9) |
| **G7** : l'invité reçoit le Program en 1280×720 (H264, 199 images en 4 s) et son *mix-minus* : les bips à 1 kHz de l'autre input, pas son propre 440 Hz (environ 73 dB d'écart), alors que ce 440 Hz est bien dans le mix | `io-gst` `outputs::tests::a_guest_receives_the_program_and_its_mix_minus` | CI (Linux ; Windows : ignoré, temps réel sur WARP) |
| Lecteur sans H264 : le retour en VP8 | `io-gst` `outputs::tests::a_guest_without_h264_receives_vp8` | CI (Linux) |
| Page de l'invité avec un vrai navigateur (Chromium sans fenêtre, fausse caméra, certificat auto-signé accepté) : l'input invité passe en direct et son retour vit, sans boucle de reconnexion | `vma` `tests/guest_page.rs` `a_browser_guest_joins_and_receives_the_show` | ignoré (Chromium) : machine de dev |
| UI : « Invité à distance » ajoute un invité avec son lien ; ses réglages donnent le lien à copier, « Nouveau lien », « Révoquer » | `ui` `switcher::{a_guest_is_added_with_a_link_of_its_own, a_guest_link_is_copied_renewed_or_revoked}` | CI |
| Certificat fourni : servi sous son nom (page, WHIP), aucun certificat auto-signé fabriqué ; illisible ou clé d'un autre certificat → serveur non démarré, avec la raison | `vma-api` `guests::{a_provided_certificate_is_served_under_its_name, a_wrong_provided_certificate_is_told}`, `guests::tests::*` | CI |
| UI : Réglages → Invités à distance règle le certificat fourni (fichiers, nom dans les liens), appliqué seulement complet ; le lien de l'invité donne alors ce nom, sans l'avertissement du certificat auto-signé | `ui` `switcher::a_provided_certificate_is_set_for_the_guests` | CI |
| API compat : `VideoCall`, `callConnected`, le lien jamais écrit | `vma-api` `compat::xml::tests::a_guest_is_a_video_call` | CI |
| *Mix-minus* : le Master sans la tranche de l'invité, après le fader du Master ; un invité sans son entend tout | `audio` `mixer::tests::a_mix_minus_is_the_master_without_its_strip` ; `engine` `audio::tests::a_guest_hears_the_master_without_itself` | CI |
