#!/usr/bin/env bash
# Acceptance H15 (Phase 8, last soak), one run in the real application (20 min by default):
# the C14 base (6 sync sources 1080p50 with sound, two ±100 ppm off, mixed; one transition in
# three a stinger; one recording, one RTMP stream), a handball match played fast with four
# sport titles in the overlays (`--match-load`: the score with its clock, suspensions and
# timeouts in overlay 1; player, suspension, goal coming and going in overlays 2–4), and the
# web controller with eight pages (`--web-load`: four want the thumbnails, four send calls
# and time the tally). 0 picture missed or repeated.
#
# The four overlay channels go to the sport titles: the D11 HTML pages and the PNG panel are
# left out (D11 and E13 measured them), and the lower third tied to a data source was soaked
# in 8A (`--titles-load`). The stream is not read back for beep − flash: the titles are dark
# and the analyser needs light keys (C14, D11 measured it).
#
#   VMA_MEDIAMTX=/path/to/mediamtx tests/soak/phase8-h15.sh
#   VMA_SOAK_SECS=60 VMA_MEDIAMTX=… tests/soak/phase8-h15.sh   # short trial
#   VMA_KEEP_DIR=…                     # where the recording is kept on failure (default: /tmp)
#
# MediaMTX (MIT) is not part of the repository: download v1.21.2 and check its SHA-256
# against .github/workflows/ci.yml. Leave the machine alone while it runs.
set -uo pipefail
cd "$(dirname "$0")/../.."
: "${VMA_MEDIAMTX:?set VMA_MEDIAMTX to the MediaMTX binary}"
cargo build --release || exit 1

secs=${VMA_SOAK_SECS:-1200}
port=${VMA_RTMP_PORT:-1935}
day=$(date +%F)
report="tests/soak/reports/$day-phase8-h15-linux.md"
work=$(mktemp -d)
trap 'kill "$server" 2>/dev/null; rm -rf "$work"' EXIT

# The stinger: a white ball on transparent, 50 pictures at 50p (as D11).
gst-launch-1.0 -q videotestsrc pattern=ball background-color=0x00000000 num-buffers=50 \
    ! video/x-raw,width=1920,height=1080,framerate=50/1,format=RGBA \
    ! avenc_png ! qtmux ! filesink location="$work/stinger.mov" || exit 1

cat > "$work/mediamtx.yml" <<YML
logLevel: warn
rtsp: false
hls: false
webrtc: false
srt: false
moq: false
api: false
metrics: false
pprof: false
playback: false
rtmp: true
rtmpAddress: 127.0.0.1:$port
paths:
  all_others:
YML
(cd "$work" && exec "$VMA_MEDIAMTX" mediamtx.yml) > "$work/mediamtx.log" 2>&1 &
server=$!
sleep 1

VMA_STREAM_KEY=$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')
export VMA_STREAM_KEY
mkdir -p "$work/rec"
echo "== H15 : $secs s → $report"
./target/release/vma --soak "$secs" --no-journal \
    --inputs 6 --sync-inputs --input-drifts 0,0,0,0,100,-100 \
    --stinger "$work/stinger.mov" \
    --record "$work/rec" \
    --stream "rtmp://127.0.0.1:$port/live" \
    --match-load --web-load \
    --report "$report"
status=$?
grep -m1 '^\*\*Verdict' "$report" || status=1
ls -l "$work/rec"
if [ "$status" -ne 0 ]; then
    keep="${VMA_KEEP_DIR:-${TMPDIR:-/tmp}}/vma-h15-$(date +%F-%H%M%S)"
    mv "$work/rec" "$keep" && echo "Enregistrement gardé : $keep"
fi
exit $status
