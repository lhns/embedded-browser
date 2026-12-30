# Sourced by scripts/qemu-s3-browser.sh and scripts/qemu-p4-browser.sh, inside their container:
# the corpus server's start and the verdict on the JS corpus run (boards/shared-qemu/corpus.rs).
#
#   corpus_server_wait PID LOG       waits until the server (scripts/qemu-corpus-server.py, started
#                                    in the background with its output in LOG) listens on all its
#                                    ports; returns 1 with its output if it exited first (a busy
#                                    port), so QEMU is not started against a missing server
#   corpus_check SERIAL_LOG LABEL    prints what failed, prefixed with LABEL; returns 1 on a failure
#
# The run needs `eb: corpus: done` with 0 failed and the committed items passed; the fetched
# ones too whenever their scripts were fetched (tools/js-spike/fetch_corpus.py, as CI does).
# The items are in testpages/js/qemu-corpus.txt. Expects the testpages at /src/testpages.
corpus_check() {
  local log=$1 label=$2 lines item port script rc=0 checked=0
  lines=$(tr -d '\r' < "$log" | grep -E '^eb: corpus' || true)
  grep -qE '^eb: corpus: done, [0-9]+ passed, 0 failed' <<< "$lines" \
    || { echo "$label: not done, or an item failed"; rc=1; }
  while read -r item port script; do
    [[ $script == - || -f /src/$script ]] || continue
    checked=$((checked + 1))
    grep -q "^eb: corpus $item: ok," <<< "$lines" || { echo "$label: $item did not pass"; rc=1; }
  done < <(sed 's/#.*//' /src/testpages/js/qemu-corpus.txt)
  # An empty or unreadable manifest must not pass on the done line alone.
  ((checked > 0)) || { echo "$label: no corpus items to check"; rc=1; }
  return $rc
}

corpus_server_wait() {
  local pid=$1 log=$2 i
  for ((i = 0; i < 300; i++)); do
    grep -qx ready "$log" 2>/dev/null && return 0
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  echo "the corpus server did not start:"; cat "$log"
  return 1
}
