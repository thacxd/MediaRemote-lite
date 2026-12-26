#!/usr/bin/env bash
set -euo pipefail
binary="$(realpath "$1")"
work="$(mktemp -d)"
pid=""
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  rm -rf "$work"
}
trap cleanup EXIT
mkdir "$work/bin"
export MOCK_LOG="$work/log"
export PATH="$work/bin:$PATH"
cat > "$work/bin/playerctl" <<'MOCK'
#!/bin/bash
set -eu
[[ "$*" == "play-pause" ]]
echo play >> "$MOCK_LOG"
MOCK
cat > "$work/bin/wpctl" <<'MOCK'
#!/bin/bash
set -eu
case "$*" in
  'set-volume --limit 1.0 @DEFAULT_AUDIO_SINK@ 2%+') echo up >> "$MOCK_LOG";;
  'set-volume --limit 1.0 @DEFAULT_AUDIO_SINK@ 2%-') echo down >> "$MOCK_LOG";;
  *) echo unexpected-command >> "$MOCK_LOG"; exit 1;;
esac
MOCK
chmod +x "$work/bin/"*
status=0
timeout 2 "$binary" --invalid >/dev/null 2>&1 || status=$?
test "$status" = 1
"$binary" > "$work/server" 2>&1 &
pid=$!
url=http://127.0.0.1:8765
for i in {1..30}; do
  if curl --noproxy '*' -fsS --max-time 1 -D "$work/headers" "$url/" > "$work/page" 2>/dev/null; then break; fi
  sleep .2
done
kill -0 "$pid"
grep -q 'Play / Pause' "$work/page"
python3 - "$work/page" "$work/headers" <<'PY'
import sys, re, hashlib, base64
page=open(sys.argv[1]).read()
headers=open(sys.argv[2]).read()
for tag in ('style','script'):
    content=re.search(f'<{tag}>(.*?)</{tag}>',page,re.S).group(1)
    digest=base64.b64encode(hashlib.sha256(content.encode()).digest()).decode()
    assert f"'sha256-{digest}'" in headers
PY
for action in play up down up; do
  test "$(curl --noproxy '*' -sS -o /dev/null -w '%{http_code}' --max-time 10 -X POST -H "Origin: $url" -H 'X-Media-Remote: 1' "$url/$action")" = 204
done
test "$(curl --noproxy '*' -sS -o /dev/null -w '%{http_code}' --max-time 3 -X POST "$url/play")" = 403
test "$(curl --noproxy '*' -sS -o /dev/null -w '%{http_code}' --max-time 3 -X POST -H 'Origin: http://evil.example' -H 'X-Media-Remote: 1' "$url/play")" = 403
named_url=http://remote.example:8765
named_client=(--interface 127.0.0.2 --resolve remote.example:8765:127.0.0.1)
curl --noproxy '*' "${named_client[@]}" -fsS --max-time 3 "$named_url/" > "$work/named-page"
cmp "$work/page" "$work/named-page"
test "$(curl --noproxy '*' "${named_client[@]}" -sS -o /dev/null -w '%{http_code}' --max-time 3 -X POST -H "Origin: $named_url" -H 'X-Media-Remote: 1' "$named_url/play")" = 204
printf 'play\nup\ndown\nup\nplay\n' | diff - "$MOCK_LOG"
echo "HTTP, alternate client address, hostname, CSP and mocked command tests passed."
