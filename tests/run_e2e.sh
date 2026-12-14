#!/bin/sh
# End-to-end tests for the Muse subscription HTTP path.
# Talks only to the clients (fx, smelt) and the proxy HTTP surface.
# Uses the real subscription and spends quota. No secrets are printed.
# Usage: tests/run_e2e.sh [--only smelt|fx|proxy]
set -u

ONLY="${2:-}"
[ "${1:-}" != "--only" ] && ONLY=""
PASS=0; FAIL=0
report() { # name ok detail
  if [ "$2" = 0 ]; then echo "PASS: $1 $3"; PASS=$((PASS+1));
  else echo "FAIL: $1 $3"; FAIL=$((FAIL+1)); fi
}
EXPECTED='alpha
BETA-EDITED
gamma'
MARKER='E2E-DONE-7'

case_proxy() {
  code=$(curl -s -o /dev/null -w '%{http_code}' -m 5 http://127.0.0.1:48174/healthz)
  [ "$code" = 200 ]; report "proxy healthz" $? ""
  models=$(curl -s -m 30 http://127.0.0.1:48174/v1/models)
  echo "$models" | grep -q 'muse-ember-1.1'; report "proxy models list" $? ""
}

run_chain() { # client smelt|fx
  client="$1"; dir=$(mktemp -d)
  path="$dir/chain.txt"
  prompt="Do these steps with your tools, in order: 1) create the file $path with three lines: alpha, beta, gamma 2) edit $path replacing beta with BETA-EDITED 3) read $path back 4) reply with exactly: $MARKER followed by the file content"
  t0=$(date +%s)
  if [ "$client" = smelt ]; then
    out=$(smelt -C "$dir" --headless --ephemeral -m muse-api/muse-ember-1.1 \
          --mode yolo --format json "$prompt" 2>&1)
    echo "$out" | grep -q 'TokenUsage'; report "smelt TokenUsage event" $? ""
  else
    out=$(cd "$dir" && fx ask --provider muse-api --model muse-ember-1.1 \
          --effort medium --full-access --no-save "$prompt" 2>&1)
  fi
  echo "  $client wall: $(( $(date +%s) - t0 ))s"
  content=$(cat "$path" 2>/dev/null)
  [ "$content" = "$EXPECTED" ]; report "$client file content exact" $? ""
  echo "$out" | grep -q "$MARKER"; report "$client reply marker" $? ""
  rm -rf "$dir"
}

[ -z "$ONLY" ] || [ "$ONLY" = proxy ] && case_proxy
[ -z "$ONLY" ] || [ "$ONLY" = smelt ] && run_chain smelt
[ -z "$ONLY" ] || [ "$ONLY" = fx ] && run_chain fx
echo ""
echo "$PASS/$((PASS+FAIL)) passed"
[ "$FAIL" = 0 ]
