# Essai WHIP / WHEP (7B.1, ADR 0019)

Code jetable de l'essai du 2026-11-28 : `webrtcbin` derrière une signalisation WHIP / WHEP
sur axum, contre un client GStreamer et un vrai Chromium. Hors du workspace (son propre
`[workspace]`) : ni lints, ni CI, ni `cargo deny`. Il sert de référence pour les étapes
7B.2 et suivantes ; il ne fait pas partie de VMA. Les `unwrap` y sont voulus.

```sh
cd tests/trials/webrtc-whip-whep && cargo build --release
target/release/webrtc-trial all 8199 10            # client GStreamer → serveur, 10 s
target/release/webrtc-trial serve 8199 30 &         # serveur seul, puis Chromium sans fenêtre :
chromium --headless=new --use-fake-ui-for-media-stream \
  --use-fake-device-for-media-stream=fps=50 --autoplay-policy=no-user-gesture-required \
  --user-data-dir=/tmp/chr http://127.0.0.1:8199/
TRIAL_VIDEO=H264 target/release/webrtc-trial serve 8199 30   # le navigateur envoie en H264
```
Le retour WHEP en H264 n'est pas câblé dans l'essai (payloader VP8 seulement).
