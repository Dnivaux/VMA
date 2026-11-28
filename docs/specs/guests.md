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
  - L'opérateur peut fournir le sien (`GuestTls::Provided`) ; le réglage arrive à
    l'étape 7B.5.
  - Une poignée de main TLS se fait sur sa propre tâche, 10 s au plus : un client lent ne
    retient pas les autres.
- **Routes** (RFC 9725, sans trickle ICE) :

  | Requête | Réponse |
  |---|---|
  | `POST /whip/<lien>`, ou `POST /whip` avec `Authorization: Bearer <lien>` (logiciels d'émission), corps `application/sdp` (64 Kio au plus) | `201` avec la réponse SDP et `Location: /whip/<lien>/<session>` ; `409` si une session vit déjà ; `404` si le lien est inconnu ou révoqué ; `400` si l'offre ne peut pas être servie (avec la raison) ; `415` si le corps n'est pas du SDP ; `503` si l'input n'est pas encore ouvert ou si la réponse tarde (12 s) |
  | `DELETE /whip/<lien>/<session>` | `200`, l'invité part ; `404` si la session est inconnue |
  | `PATCH` | `405` |
- **Logs** : par input et par numéro de session, **jamais avec le lien**.

## Critères (étape 7B.3)
| Critère | Test | Statut |
|---|---|---|
| Lien : 128 bits en hexadécimal, un par invité, 4 invités au plus, trouvé par lui seul | `engine` `guest::tests::{a_new_link_is_128_random_bits_in_hexadecimal, four_guests_each_found_by_its_own_link}` | CI |
| **G8** : un nouveau lien, ou aucun, révoque l'ancien et arrête la session | `engine` `guest::tests::a_new_link_or_none_revokes_the_old_one_at_once` ; `vma-api` `guests::a_revoked_link_answers_nothing_and_the_server_closes_without_links` | CI |
| **G8** : le lien n'est jamais écrit en clair (journal, état, `Debug`), ni dans le projet | `engine` `guest::tests::a_link_is_never_written_in_clear` ; `project` `a_guest_link_is_kept_with_the_keys_not_in_the_project` | CI |
| Serveur : HTTPS (certificat auto-signé gardé, clé privée), écoute seulement tant qu'un lien existe ; offre → `201` + SDP + `Location`, une session à la fois (`409`), `DELETE`, `404`, `405`, Bearer, `415` | `vma-api` `guests::*` | CI |
| **G6** : un invité (client WHIP de test, VP8 + Opus à 25p) est synchro à une image près dans un enregistrement du Program : 0 à 1,8 ms en moyenne sur 6 essais (machine de dev) | `io-gst` `outputs::tests::a_guest_is_in_sync_to_a_frame` | CI (Linux ; Windows : ignoré, comme C9) |
