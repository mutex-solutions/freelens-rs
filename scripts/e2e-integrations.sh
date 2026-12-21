#!/usr/bin/env bash
# Integration E2E checks: insights, extensions, plugins, bridge/MCP, HTTP MCP and desktop smoke.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${FREELENS_BIN:-$ROOT/target/debug/freelens}"
KUBECONFIG_FILE="${KUBECONFIG:-/tmp/kind-freelens-kubeconfig}"
NS="freelens-integrations"
export KUBECONFIG="$KUBECONFIG_FILE"
T="$(mktemp -d /tmp/freelens-e2e-integrations.XXXXXX)"
export FREELENS_STATE_DIR="$T/state"
export FREELENS_EXTENSIONS_DIR="$T/extensions"
export FREELENS_PLUGINS_DIR="$T/plugins"
export XDG_RUNTIME_DIR="$T/run"
mkdir -p "$XDG_RUNTIME_DIR"
DAEMON_PID=""

cleanup() {
  if [ -n "$DAEMON_PID" ]; then
    kill -INT "$DAEMON_PID" 2>/dev/null || true
    wait "$DAEMON_PID" 2>/dev/null || true
  fi
  kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
  for crd in kustomizations.kustomize.toolkit.fluxcd.io applications.argoproj.io gateways.gateway.networking.k8s.io httproutes.gateway.networking.k8s.io vulnerabilityreports.aquasecurity.github.io; do
    kubectl --kubeconfig "$KUBECONFIG" delete crd "$crd" --ignore-not-found=true >/dev/null 2>&1 || true
  done
  rm -rf "$T"
}
trap cleanup EXIT

if [ ! -x "$BIN" ]; then echo "binary not found: $BIN" >&2; exit 1; fi
if [ ! -r "$KUBECONFIG" ]; then echo "kubeconfig not found: $KUBECONFIG" >&2; exit 1; fi

pass=0; fail=0
pass_msg() { echo "PASS  $1"; pass=$((pass + 1)); }
fail_msg() { echo "FAIL  $1" >&2; fail=$((fail + 1)); }
check() {
  local name="$1"; shift; local expect="$1"; shift; local out
  if out="$("$@" 2>&1)" && grep -qF -- "$expect" <<<"$out"; then pass_msg "$name"; else fail_msg "$name (expected: $expect)"; echo "$out" | head -20 >&2; fi
}
check_exit() {
  local name="$1"; local expected="$2"; shift 2; local out code
  set +e; out="$("$@" 2>&1)"; code=$?; set -e
  if [ "$code" -eq "$expected" ]; then pass_msg "$name"; else fail_msg "$name (expected exit $expected, got $code)"; echo "$out" | head -20 >&2; fi
}

# --- fixtures: insights CRDs + resources -----------------------------------
kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
for crd in kustomizations.kustomize.toolkit.fluxcd.io applications.argoproj.io gateways.gateway.networking.k8s.io httproutes.gateway.networking.k8s.io vulnerabilityreports.aquasecurity.github.io; do
  kubectl --kubeconfig "$KUBECONFIG" delete crd "$crd" --ignore-not-found=true >/dev/null 2>&1 || true
done
kubectl --kubeconfig "$KUBECONFIG" apply -f "$ROOT/scripts/e2e-insights-crds.yaml" >/dev/null
kubectl --kubeconfig "$KUBECONFIG" wait --for=condition=Established --timeout=60s \
  crd/kustomizations.kustomize.toolkit.fluxcd.io crd/applications.argoproj.io \
  crd/gateways.gateway.networking.k8s.io crd/httproutes.gateway.networking.k8s.io \
  crd/vulnerabilityreports.aquasecurity.github.io >/dev/null
kubectl --kubeconfig "$KUBECONFIG" apply -f "$ROOT/scripts/e2e-insights-resources.yaml" >/dev/null
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" rollout status deployment/web --timeout=120s >/dev/null

# --- insights --------------------------------------------------------------
GITOPS_JSON="$("$BIN" gitops status -o json)"
python3 - "$GITOPS_JSON" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['flux_available'] and d['argo_available'], d
assert d['totals']['healthy']>=1 and d['totals']['degraded']>=1, d['totals']
assert {a['engine'] for a in d['apps']} >= {'flux','argo'}
PY
[ $? -eq 0 ] && pass_msg "gitops status" || fail_msg "gitops status"

GATEWAY_JSON="$("$BIN" gateway status -o json)"
python3 - "$GATEWAY_JSON" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['available'] and len(d['gateways'])>=1 and len(d['routes'])>=1, d
assert any(g['name']=='gw' and g['accepted'] and g['programmed'] for g in d['gateways'])
assert any(r['kind']=='HTTPRoute' and r['accepted'] for r in d['routes'])
PY
[ $? -eq 0 ] && pass_msg "gateway status" || fail_msg "gateway status"

SEC_JSON="$("$BIN" security summary -o json)"
python3 - "$SEC_JSON" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['trivy_available'] and d['vulnerability_reports']>=1, d
assert d['critical']==2 and d['high']==3 and d['medium']==4 and d['low']==5, d
assert any(f['code']=='VulnerabilityReport' for f in d['findings'])
PY
[ $? -eq 0 ] && pass_msg "security summary" || fail_msg "security summary"

COST_JSON="$("$BIN" cost estimate -n "$NS" -o json)"
python3 - "$COST_JSON" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['pods']>=2, d
assert abs(d['total_cpu_cores']-0.75)<1e-6, d
assert abs(d['total_memory_gib']-1.125)<1e-6, d
assert d['total_cost']>0, d
PY
[ $? -eq 0 ] && pass_msg "cost estimate" || fail_msg "cost estimate"

# --- extensions ------------------------------------------------------------
mkdir -p "$T/ext-src/ui"
printf '<!doctype html><html><body><h1>Ext</h1><script>document.title="ext"</script></body></html>' > "$T/ext-src/ui/index.html"
HASH="$(sha256sum "$T/ext-src/ui/index.html" | awk '{print $1}')"
cat > "$T/ext-src/freelens-extension.json" <<EOF
{"name":"integration-ext","version":"1.0.0","description":"Integration test extension","permissions":["cluster.read","resources.read"],"ui":"ui/index.html","checksums":{"ui/index.html":"$HASH"}}
EOF
check "extensions install" '"name": "integration-ext"' "$BIN" extensions install "$T/ext-src" -o json
check "extensions list" "integration-ext" "$BIN" extensions list
check "extensions ui CSP" "Content-Security-Policy" "$BIN" extensions ui integration-ext
check "extensions broker allowed" "kind-freelens-e2e" "$BIN" extensions broker integration-ext contexts.list
check_exit "extensions broker denied" 1 "$BIN" extensions broker integration-ext logs.get --params '{"pod":"x"}'
check "extensions disable" "Disabled extension integration-ext" "$BIN" extensions disable integration-ext
check_exit "extensions disabled ui denied" 1 "$BIN" extensions ui integration-ext
"$BIN" extensions enable integration-ext >/dev/null
"$BIN" extensions remove integration-ext >/dev/null

# --- plugins ---------------------------------------------------------------
cat > "$T/echo-plugin.yaml" <<'EOF'
name: echo-plugin
description: Echo arguments literally
command: /bin/sh
args: ["-c", "printf '%s\\n' \"$@\"", "sh", "{message}"]
placeholders:
  - name: message
    required: true
risk: read_only
timeout_seconds: 5
EOF
cat > "$T/mutate-plugin.yaml" <<'EOF'
name: mutate-plugin
description: Mutating plugin test
command: /bin/echo
args: ["mutated"]
placeholders: []
risk: mutating
timeout_seconds: 5
EOF
check "plugin install" "Installed plugin echo-plugin" "$BIN" plugin install "$T/echo-plugin.yaml"
"$BIN" plugin install "$T/mutate-plugin.yaml" >/dev/null
check "plugin list" "echo-plugin" "$BIN" plugin list
OUT="$("$BIN" plugin run echo-plugin --arg 'message=$(echo injected); `id` spaces')"
if [ "$OUT" = '$(echo injected); `id` spaces' ]; then pass_msg "plugin literal argv (no shell interpolation)"; else fail_msg "plugin literal argv"; fi
check "plugin render" '"$(echo injected); `id` spaces"' "$BIN" plugin render echo-plugin --arg 'message=$(echo injected); `id` spaces'
check_exit "mutating plugin without --yes fails closed" 6 bash -c "'$BIN' plugin run mutate-plugin </dev/null"
check "mutating plugin with --yes runs" "mutated" "$BIN" plugin run mutate-plugin --yes
check "plugin audit recorded" "plugin echo-plugin" "$BIN" audit tail --limit 10

# --- bridge daemon + MCP + events ------------------------------------------
"$BIN" daemon > "$T/daemon.out" 2> "$T/daemon.err" &
DAEMON_PID=$!
for _ in $(seq 1 60); do
  [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && [ -s "$XDG_RUNTIME_DIR/freelens/bridge.token" ] && break
  sleep 0.2
done
if [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ]; then pass_msg "bridge socket created"; else fail_msg "bridge socket created"; fi
check "bridge status running" '"running": true' "$BIN" bridge status -o json
check "bridge call health" '"ok": true' "$BIN" bridge call health -o json
if python3 "$ROOT/scripts/e2e-bridge-mcp.py" "$BIN" "$KUBECONFIG" "$NS"; then
  pass_msg "bridge + MCP wait_seconds + events + auth"
else
  fail_msg "bridge + MCP wait_seconds + events + auth"
fi
if python3 "$ROOT/scripts/e2e-mcp-write.py" "$BIN" "$KUBECONFIG" "$NS"; then
  pass_msg "MCP write flow via bridge"
else
  fail_msg "MCP write flow via bridge"
fi

# --- HTTP MCP --------------------------------------------------------------
if python3 "$ROOT/scripts/e2e-http-mcp.py" "$BIN" "$KUBECONFIG"; then
  pass_msg "HTTP MCP loopback + auth + Host/Origin checks"
else
  fail_msg "HTTP MCP loopback + auth + Host/Origin checks"
fi

# --- bridge graceful shutdown removes socket/token -------------------------
kill -INT "$DAEMON_PID" 2>/dev/null || true
wait "$DAEMON_PID" 2>/dev/null || true
DAEMON_PID=""
if [ ! -e "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && [ ! -e "$XDG_RUNTIME_DIR/freelens/bridge.token" ]; then
  pass_msg "bridge shutdown cleans socket/token"
else
  fail_msg "bridge shutdown cleans socket/token"
fi

# --- optional desktop bridge smoke (if desktop binary exists) --------------
DESKTOP="${FREELENS_DESKTOP_BIN:-$ROOT/apps/desktop/src-tauri/target/debug/freelens-desktop}"
if [ -x "$DESKTOP" ] && command -v xvfb-run >/dev/null 2>&1; then
  xvfb-run -a "$DESKTOP" > "$T/desktop.out" 2> "$T/desktop.err" &
  DPID=$!
  for _ in $(seq 1 60); do
    [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && break
    sleep 0.25
  done
  if [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && "$BIN" bridge status -o json | grep -q '"running": true'; then
    pass_msg "desktop app starts embedded bridge daemon"
  else
    fail_msg "desktop app starts embedded bridge daemon"
  fi
  kill $DPID 2>/dev/null || true
  wait $DPID 2>/dev/null || true
fi

echo
echo "E2E summary: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
