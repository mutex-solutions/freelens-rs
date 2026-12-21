#!/usr/bin/env bash
# Read-only CLI and MCP smoke checks against a kind cluster.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${FREELENS_BIN:-$ROOT/target/debug/freelens}"
KUBECONFIG_FILE="${KUBECONFIG:-/tmp/kind-freelens-kubeconfig}"
export KUBECONFIG="$KUBECONFIG_FILE"

if [ ! -x "$BIN" ]; then
  echo "binary not found: $BIN (run: cargo build -p freelens-cli)" >&2
  exit 1
fi
if [ ! -r "$KUBECONFIG" ]; then
  echo "kubeconfig not found: $KUBECONFIG (export KUBECONFIG=/path/to/kind-kubeconfig)" >&2
  exit 1
fi

pass=0
fail=0
check() {
  local name="$1"; shift
  local expect="$1"; shift
  local out
  if out="$("$@" 2>&1)" && grep -qF -- "$expect" <<<"$out"; then
    echo "PASS  $name"
    pass=$((pass + 1))
  else
    echo "FAIL  $name (expected: $expect)" >&2
    echo "$out" | head -20 >&2
    fail=$((fail + 1))
  fi
}

check "version" "freelens" "$BIN" version
check "contexts list" "CURRENT" "$BIN" contexts list
check "contexts current" "kind-freelens-e2e" "$BIN" contexts current
check "get pods all namespaces" "crash-pod" "$BIN" get pods -A
check "get pods shows CrashLoopBackOff" "CrashLoopBackOff" "$BIN" get pods -n freelens-demo
check "get deployment wide" "Available" "$BIN" get deploy -n freelens-demo -o wide
check "get pod name output" "pod/crash-pod" "$BIN" get pod crash-pod -n freelens-demo -o name
check "get json has items" "\"items\"" "$BIN" get pods -n freelens-demo -o json
check "get json has kind" "\"kind\": \"Pod\"" "$BIN" get pods -n freelens-demo -o json
check "get yaml" "apiVersion: v1" "$BIN" get service/web -n freelens-demo -o yaml
check "describe deployment" "Available: True" "$BIN" describe deployment/web -n freelens-demo
check "describe pod" "Containers:" "$BIN" describe pod/crash-pod -n freelens-demo
check "logs single pod" "trying" "$BIN" logs crash-pod -n freelens-demo --tail 3
check "logs with selector" "[web-" "$BIN" logs -l app=web -n freelens-demo --tail 2
check "logs json" "\"logs\"" "$BIN" logs crash-pod -n freelens-demo --tail 2 -o json
check "events warning" "BackOff" "$BIN" events -n freelens-demo --warning-only
check "events for object" "Pod/crash-pod" "$BIN" events -n freelens-demo --for pod/crash-pod
check "auth can-i allowed" "yes" "$BIN" auth can-i get pods -n freelens-demo
check "top pods" "NAME" "$BIN" top pods -n freelens-demo
check "top nodes" "NAME" "$BIN" top nodes
check "api-versions" "apps/v1" "$BIN" api-versions
check "api-resources" "pods" "$BIN" api-resources --search pods
check "explain" "KIND:       Pod" "$BIN" explain pods
check "diagnose crash pod" "PodCrashLoopBackOff" "$BIN" diagnose pod/crash-pod -n freelens-demo
check "diagnose json" "\"findings\"" "$BIN" diagnose pod/crash-pod -n freelens-demo -o json
check "info" "server_version" "$BIN" info
check "doctor" "discovery" "$BIN" doctor
check "schema" "freelens.cli/v1" "$BIN" schema --json
check "agent dry-run" "\"dry_run\": true" "$BIN" agent install claude --json
if "$BIN" tui </dev/null >/tmp/freelens-tui-check.out 2>&1; then
  echo "FAIL  tui non-tty guard" >&2
  fail=$((fail + 1))
else
  if grep -q "requires a TTY" /tmp/freelens-tui-check.out; then
    echo "PASS  tui non-tty guard"
    pass=$((pass + 1))
  else
    echo "FAIL  tui non-tty guard" >&2
    fail=$((fail + 1))
  fi
fi

# MCP stdio smoke (skipped if python3 is unavailable)
if command -v python3 >/dev/null 2>&1; then
  if python3 - "$BIN" <<'PY'
import json, os, subprocess, sys, time
bin_path = sys.argv[1]
p = subprocess.Popen([bin_path, "mcp", "--read-only"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                     stderr=subprocess.PIPE, text=True, env=os.environ.copy())
def send(obj):
    p.stdin.write(json.dumps(obj) + "\n"); p.stdin.flush()
send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}})
send({"jsonrpc":"2.0","method":"notifications/initialized"})
send({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})
send({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"contexts_list","arguments":{}}})
deadline = time.time() + 15
got = {}
while time.time() < deadline and len(got) < 3:
    line = p.stdout.readline()
    if not line:
        break
    try:
        msg = json.loads(line)
    except Exception:
        continue
    if msg.get("id") in (1, 2, 3):
        got[msg["id"]] = msg
p.kill()
tools = got.get(2, {}).get("result", {}).get("tools", [])
assert len(tools) == 15, f"expected 15 read-only MCP tools, got {len(tools)}"
assert all(t.get("annotations", {}).get("readOnlyHint") is True for t in tools)
call = got.get(3, {}).get("result", {})
assert call.get("isError") is False, call
assert call.get("structuredContent", {}).get("ok") is True
PY
  then
    echo "PASS  mcp stdio smoke"
    pass=$((pass + 1))
  else
    echo "FAIL  mcp stdio smoke" >&2
    fail=$((fail + 1))
  fi
fi

echo
echo "E2E summary: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
