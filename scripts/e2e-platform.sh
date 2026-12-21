#!/usr/bin/env bash
# Platform E2E checks: insights/actions, streaming, extensions catalog, plugins, bridge lock, MCP docs and desktop smoke.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${FREELENS_BIN:-$ROOT/target/debug/freelens}"
KUBECONFIG_FILE="${KUBECONFIG:-/tmp/kind-freelens-kubeconfig}"
NS="freelens-platform"
export KUBECONFIG="$KUBECONFIG_FILE"
T="$(mktemp -d /tmp/freelens-e2e-platform.XXXXXX)"
export FREELENS_STATE_DIR="$T/state"
export FREELENS_EXTENSIONS_DIR="$T/extensions"
export FREELENS_PLUGINS_DIR="$T/plugins"
export XDG_RUNTIME_DIR="$T/run"
mkdir -p "$XDG_RUNTIME_DIR"
DAEMON_PID=""
WATCH_PID=""
EVENTS_PID=""

cleanup() {
  for p in "$WATCH_PID" "$EVENTS_PID" "$DAEMON_PID"; do
    [ -n "$p" ] && kill -INT "$p" 2>/dev/null || true
  done
  kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
  for crd in kustomizations.kustomize.toolkit.fluxcd.io applications.argoproj.io gateways.gateway.networking.k8s.io httproutes.gateway.networking.k8s.io vulnerabilityreports.aquasecurity.github.io; do
    kubectl --kubeconfig "$KUBECONFIG" delete crd "$crd" --ignore-not-found=true >/dev/null 2>&1 || true
  done
  rm -rf "$T"
}
trap cleanup EXIT

pass=0; fail=0
pass_msg() { echo "PASS  $1"; pass=$((pass + 1)); }
fail_msg() { echo "FAIL  $1" >&2; fail=$((fail + 1)); }
check() {
  local name="$1"; shift; local expect="$1"; shift; local out
  if out="$("$@" 2>&1)" && grep -qF -- "$expect" <<<"$out"; then pass_msg "$name"; else fail_msg "$name (expected: $expect)"; echo "$out" | head -25 >&2; fi
}
check_exit() {
  local name="$1"; local expected="$2"; shift 2; local out code
  set +e; out="$("$@" 2>&1)"; code=$?; set -e
  if [ "$code" -eq "$expected" ]; then pass_msg "$name"; else fail_msg "$name (expected exit $expected, got $code)"; echo "$out" | head -25 >&2; fi
}

# --- fixtures ---------------------------------------------------------------
kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
for crd in kustomizations.kustomize.toolkit.fluxcd.io applications.argoproj.io gateways.gateway.networking.k8s.io httproutes.gateway.networking.k8s.io vulnerabilityreports.aquasecurity.github.io; do
  kubectl --kubeconfig "$KUBECONFIG" delete crd "$crd" --ignore-not-found=true >/dev/null 2>&1 || true
done
kubectl --kubeconfig "$KUBECONFIG" apply -f "$ROOT/scripts/e2e-insights-crds.yaml" >/dev/null
kubectl --kubeconfig "$KUBECONFIG" wait --for=condition=Established --timeout=60s \
  crd/kustomizations.kustomize.toolkit.fluxcd.io crd/applications.argoproj.io \
  crd/gateways.gateway.networking.k8s.io crd/httproutes.gateway.networking.k8s.io \
  crd/vulnerabilityreports.aquasecurity.github.io >/dev/null
kubectl --kubeconfig "$KUBECONFIG" apply -f "$ROOT/scripts/e2e-platform-resources.yaml" >/dev/null
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" rollout status deployment/web --timeout=120s >/dev/null

# --- insights + cloud + security RBAC ---------------------------------------
GITOPS="$("$BIN" gitops status -o json)"
python3 - "$GITOPS" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['flux_available'] and d['argo_available'] and d['totals']['healthy']>=1 and d['totals']['degraded']>=1, d
PY
[ $? -eq 0 ] && pass_msg "gitops status" || fail_msg "gitops status"
GATEWAY="$("$BIN" gateway status -o json)"
python3 - "$GATEWAY" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['available'] and len(d['gateways'])>=1 and len(d['routes'])>=1, d
PY
[ $? -eq 0 ] && pass_msg "gateway status" || fail_msg "gateway status"
SEC="$("$BIN" security summary -o json)"
python3 - "$SEC" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['trivy_available'] and d['critical']==2 and d['high']==3, d
assert d['cluster_admin_bindings']>=1 and d['wildcard_roles']>=1, d
assert d['privilege_escalation_allowed']>=1 and d['host_path_mounts']>=1, d
codes={f['code'] for f in d['findings']}
assert {'VulnerabilityReport','ClusterAdminBinding','WildcardRole'} <= codes, codes
PY
[ $? -eq 0 ] && pass_msg "security summary incl. RBAC/hardening" || fail_msg "security summary incl. RBAC/hardening"
COST="$("$BIN" cost estimate -n "$NS" -o json)"
python3 - "$COST" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['pods']>=2 and abs(d['total_cpu_cores']-0.75)<1e-6 and d['total_cost']>0, d
PY
[ $? -eq 0 ] && pass_msg "cost estimate" || fail_msg "cost estimate"
CLOUD="$("$BIN" cloud status -o json)"
python3 - "$CLOUD" <<'PY'
import json,sys
d=json.loads(sys.argv[1])['data']
assert d['node_count']>=1 and d['provider']=='kind', d
assert any(n['name'] for n in d['nodes']), d
PY
[ $? -eq 0 ] && pass_msg "cloud status" || fail_msg "cloud status"

# --- GitOps actions through plan/approval -----------------------------------
check_exit "gitops reconcile non-TTY fails closed" 6 bash -c "'$BIN' gitops reconcile kustomization '$NS/apps' </dev/null"
"$BIN" gitops reconcile kustomization "$NS/apps" --yes >/dev/null
ANN="$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get kustomization apps -o jsonpath='{.metadata.annotations.reconcile\.fluxcd\.io/requestedAt}')"
if [ -n "$ANN" ]; then pass_msg "gitops reconcile patches Flux annotation"; else fail_msg "gitops reconcile patches Flux annotation"; fi
"$BIN" gitops refresh "$NS/argo-shop" --mode hard --yes >/dev/null
RANN="$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get application argo-shop -o jsonpath='{.metadata.annotations.argocd\.argoproj\.io/refresh}')"
if [ "$RANN" = "hard" ]; then pass_msg "gitops refresh patches Argo annotation"; else fail_msg "gitops refresh patches Argo annotation (got: $RANN)"; fi
"$BIN" gitops sync "$NS/argo-shop" --yes >/dev/null
OP="$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get application argo-shop -o jsonpath='{.operation.sync.revision}')"
if [ "$OP" = "HEAD" ]; then pass_msg "gitops sync patches Argo operation"; else fail_msg "gitops sync patches Argo operation (got: $OP)"; fi

# --- streaming watch --------------------------------------------------------
"$BIN" get pods -n "$NS" -o ndjson -w --output-watch-events > "$T/watch.out" 2> "$T/watch.err" &
WATCH_PID=$!
sleep 1
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" run watch-pod --image=busybox:1.36 --restart=Never -- sleep 30 >/dev/null
for _ in $(seq 1 30); do
  grep -q 'watch-pod' "$T/watch.out" && break
  sleep 0.3
done
kill -INT "$WATCH_PID" 2>/dev/null || true
wait "$WATCH_PID" 2>/dev/null || true
WATCH_PID=""
python3 - "$T/watch.out" <<'PY'
import json,sys
lines=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]
assert lines and all('type' in l and 'seq' in l and 'ts' in l and 'object' in l for l in lines)
assert any(l['type']=='ADDED' and l['object'].get('metadata',{}).get('name')=='watch-pod' for l in lines), lines[-2:]
PY
[ $? -eq 0 ] && pass_msg "get -w streaming NDJSON detects new pod" || fail_msg "get -w streaming NDJSON detects new pod"
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" delete pod watch-pod --ignore-not-found=true >/dev/null 2>&1 || true

"$BIN" events -n "$NS" -w --output-watch-events > "$T/events.out" 2> "$T/events.err" &
EVENTS_PID=$!
sleep 2
kill -INT "$EVENTS_PID" 2>/dev/null || true
wait "$EVENTS_PID" 2>/dev/null || true
EVENTS_PID=""
python3 - "$T/events.out" <<'PY'
import json,sys
lines=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]
assert lines and all(l.get('type') in ('ADDED','MODIFIED','DELETED') for l in lines), lines[:2]
PY
[ $? -eq 0 ] && pass_msg "events -w streaming NDJSON" || fail_msg "events -w streaming NDJSON"

# --- extensions catalog + verification --------------------------------------
mkdir -p "$T/catalog-src/ui"
printf '<!doctype html><html><body><h1>Catalog</h1><script>document.title="catalog"</script></body></html>' > "$T/catalog-src/ui/index.html"
HASH="$(sha256sum "$T/catalog-src/ui/index.html" | awk '{print $1}')"
cat > "$T/catalog-src/freelens-extension.json" <<EOF
{"name":"catalog-ext","version":"1.0.0","description":"Catalog test extension","permissions":["cluster.read","resources.read"],"ui":"ui/index.html","checksums":{"ui/index.html":"$HASH"}}
EOF
cat > "$T/catalog.json" <<EOF
{"apiVersion":"freelens.catalog/v1","entries":[{"name":"catalog-ext","version":"1.0.0","description":"Catalog test extension","permissions":["cluster.read","resources.read"],"source":"catalog-src"}]}
EOF
check "extensions catalog list" '"name": "catalog-ext"' "$BIN" extensions catalog --path "$T/catalog.json" -o json
check "extensions catalog install" '"name": "catalog-ext"' "$BIN" extensions catalog-install catalog-ext --path "$T/catalog.json" -o json
check "extensions list after catalog install" "catalog-ext" "$BIN" extensions list
check_exit "extensions verify unsigned fails" 1 "$BIN" extensions verify catalog-ext
check_exit "extensions run-wasm without wasm fails" 1 "$BIN" extensions run-wasm catalog-ext echo --params '{}'
"$BIN" extensions remove catalog-ext >/dev/null

# --- plugin env allowlist sandbox ------------------------------------------
cat > "$T/env-plugin.yaml" <<'EOF'
name: env-plugin
description: Environment allowlist test
command: /bin/sh
args: ["-c", "printf '%s|%s' \"$ALLOWED_ENV\" \"$SECRET_ENV\""]
placeholders: []
risk: read_only
timeout_seconds: 5
env_allowlist: ["ALLOWED_ENV"]
EOF
"$BIN" plugin install "$T/env-plugin.yaml" >/dev/null
OUT="$(ALLOWED_ENV=visible SECRET_ENV=hidden "$BIN" plugin run env-plugin)"
if [ "$OUT" = "visible|" ]; then pass_msg "plugin env_allowlist hides other env vars"; else fail_msg "plugin env_allowlist (got: '$OUT')"; fi

# --- bridge lock + MCP ------------------------------------------------------
"$BIN" daemon > "$T/daemon.out" 2> "$T/daemon.err" &
DAEMON_PID=$!
for _ in $(seq 1 60); do
  [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && [ -s "$XDG_RUNTIME_DIR/freelens/bridge.token" ] && break
  sleep 0.2
done
if [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && [ -f "$XDG_RUNTIME_DIR/freelens/agent.lock" ]; then
  pass_msg "bridge socket/token/lock present"
else
  fail_msg "bridge socket/token/lock present"
fi
set +e
"$BIN" daemon > "$T/daemon2.out" 2> "$T/daemon2.err"
SECOND_CODE=$?
set -e
if [ "$SECOND_CODE" -ne 0 ] && "$BIN" bridge status -o json | grep -q '"running": true'; then
  pass_msg "second bridge daemon refused; first healthy"
else
  fail_msg "second bridge daemon refused (code $SECOND_CODE)"
fi
if python3 "$ROOT/scripts/e2e-mcp-docs.py" "$BIN" "$KUBECONFIG"; then
  pass_msg "MCP resources, prompts, elicitation schema"
else
  fail_msg "MCP resources, prompts, elicitation schema"
fi
kill -INT "$DAEMON_PID" 2>/dev/null || true
wait "$DAEMON_PID" 2>/dev/null || true
DAEMON_PID=""
if [ ! -e "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && [ ! -e "$XDG_RUNTIME_DIR/freelens/bridge.token" ] && [ ! -e "$XDG_RUNTIME_DIR/freelens/agent.lock" ]; then
  pass_msg "bridge shutdown cleans socket/token/lock"
else
  fail_msg "bridge shutdown cleans socket/token/lock"
fi

# --- optional desktop smoke (binary + UI dist built) ------------------------
DESKTOP="${FREELENS_DESKTOP_BIN:-$ROOT/apps/desktop/src-tauri/target/debug/freelens-desktop}"
if [ -x "$DESKTOP" ] && [ -f "$ROOT/apps/desktop/ui/dist/index.html" ] && command -v xvfb-run >/dev/null 2>&1; then
  xvfb-run -a timeout 8s "$DESKTOP" > "$T/desktop.out" 2> "$T/desktop.err" &
  DPID=$!
  for _ in $(seq 1 60); do
    [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && break
    sleep 0.25
  done
  if [ -S "$XDG_RUNTIME_DIR/freelens/agent.sock" ] && "$BIN" bridge status -o json | grep -q '"running": true'; then
    pass_msg "desktop binary starts embedded bridge"
  else
    fail_msg "desktop binary starts embedded bridge"
  fi
  kill $DPID 2>/dev/null || true
  wait $DPID 2>/dev/null || true
fi

echo
echo "E2E summary: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
