#!/usr/bin/env bash
# Mutation and approval E2E checks against a kind cluster.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${FREELENS_BIN:-$ROOT/target/debug/freelens}"
KUBECONFIG_FILE="${KUBECONFIG:-/tmp/kind-freelens-kubeconfig}"
NS="freelens-write"
export KUBECONFIG="$KUBECONFIG_FILE"
export FREELENS_STATE_DIR="$(mktemp -d /tmp/freelens-e2e-state.XXXXXX)"
CHART_DIR="$(mktemp -d /tmp/freelens-e2e-chart.XXXXXX)"
TMP_DIR="$(mktemp -d /tmp/freelens-e2e-files.XXXXXX)"

cleanup() {
  kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
  rm -rf "$FREELENS_STATE_DIR" "$CHART_DIR" "$TMP_DIR"
}
trap cleanup EXIT

if [ ! -x "$BIN" ]; then
  echo "binary not found: $BIN" >&2
  exit 1
fi
if [ ! -r "$KUBECONFIG" ]; then
  echo "kubeconfig not found: $KUBECONFIG" >&2
  exit 1
fi

pass=0
fail=0
pass_msg() { echo "PASS  $1"; pass=$((pass + 1)); }
fail_msg() { echo "FAIL  $1" >&2; fail=$((fail + 1)); }

check() {
  local name="$1"; shift
  local expect="$1"; shift
  local out
  if out="$("$@" 2>&1)" && grep -qF -- "$expect" <<<"$out"; then
    pass_msg "$name"
  else
    fail_msg "$name (expected: $expect)"
    echo "$out" | head -25 >&2
  fi
}

check_exit() {
  local name="$1"; local expected="$2"; shift 2
  local out code
  set +e
  out="$("$@" 2>&1)"
  code=$?
  set -e
  if [ "$code" -eq "$expected" ]; then
    pass_msg "$name"
  else
    fail_msg "$name (expected exit $expected, got $code)"
    echo "$out" | head -25 >&2
  fi
}

current_pod() {
  kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get pods -l app=web -o json | python3 -c "import json,sys
d=json.load(sys.stdin)
pods=[p for p in d.get('items',[]) if p.get('metadata',{}).get('deletionTimestamp') is None and p.get('status',{}).get('phase')=='Running' and any(c.get('type')=='Ready' and c.get('status')=='True' for c in p.get('status',{}).get('conditions',[]))]
print(pods[0]['metadata']['name'] if pods else '')"
}

kubectl --kubeconfig "$KUBECONFIG" delete namespace "$NS" --ignore-not-found=true >/dev/null 2>&1 || true
kubectl --kubeconfig "$KUBECONFIG" apply -f "$ROOT/scripts/e2e-mutations-prep.yaml" >/dev/null
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" rollout status deployment/web --timeout=120s >/dev/null
POD="$(current_pod)"
NODE="$(kubectl --kubeconfig "$KUBECONFIG" get nodes -o jsonpath='{.items[0].metadata.name}')"

wait_web_settled() {
  for _ in $(seq 1 60); do
    local ok
    ok="$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get deploy web -o json | python3 -c "import json,sys
d=json.load(sys.stdin); m=d.get('metadata',{}); s=d.get('status',{}); spec=d.get('spec',{})
want=spec.get('replicas',1)
ok=(m.get('generation')==s.get('observedGeneration') and s.get('replicas')==want and s.get('updatedReplicas')==want and s.get('availableReplicas')==want and any(c.get('type')=='Available' and c.get('status')=='True' for c in s.get('conditions',[])))
print('yes' if ok else 'no')" 2>/dev/null || echo no)"
    if [ "$ok" = "yes" ]; then sleep 1; return 0; fi
    sleep 0.5
  done
  return 0
}

replicas() { kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get deploy web -o jsonpath='{.spec.replicas}'; }

# --- dry-run / plan ---------------------------------------------------------
out="$("$BIN" plan scale deployment/web -n "$NS" --replicas 3 2>&1)"
if grep -q "Plan:" <<<"$out" && [ "$(replicas)" = "2" ]; then
  pass_msg "plan scale creates plan without mutating"
else
  fail_msg "plan scale creates plan without mutating"
fi
check "dry-run client scale" "Plan:" "$BIN" --dry-run=client scale deployment/web -n "$NS" --replicas 3

# --- direct --yes flow ------------------------------------------------------
check "scale --yes" "Applied plan" "$BIN" scale deployment/web -n "$NS" --replicas 3 --yes
if [ "$(replicas)" = "3" ]; then pass_msg "scale mutated replicas to 3"; else fail_msg "scale mutated replicas to 3"; fi
check "scale back --yes" "Applied plan" "$BIN" scale deployment/web -n "$NS" --replicas 2 --yes
wait_web_settled

# --- approval flow (non-interactive -> approval_required -> approve -> apply) ---
set +e
"$BIN" scale deployment/web -n "$NS" --replicas 3 -o json </dev/null >"$TMP_DIR/approval.json" 2>/dev/null
code=$?
set -e
if [ "$code" -eq 6 ]; then pass_msg "non-interactive mutation exits 6 approval_required"; else fail_msg "non-interactive mutation exits 6 approval_required (got $code)"; fi
PLAN_ID="$(python3 -c "import json,sys; d=json.load(open('$TMP_DIR/approval.json')); print(d['data']['plan_id'])" 2>/dev/null || true)"
if grep -q '"status": "approval_required"' "$TMP_DIR/approval.json" && [ -n "$PLAN_ID" ]; then
  pass_msg "approval_required payload has plan_id"
else
  fail_msg "approval_required payload has plan_id"
fi
check "approvals show" "Summary:" "$BIN" approvals show "$PLAN_ID"
APPROVE_OUT="$("$BIN" approvals approve "$PLAN_ID" --yes)"
APPROVAL_ID="$(awk '/approval_id:/{print $2}' <<<"$APPROVE_OUT")"
if [ -n "$APPROVAL_ID" ]; then pass_msg "approvals approve prints approval_id"; else fail_msg "approvals approve prints approval_id"; fi
check "apply-plan executes" "Applied plan" "$BIN" apply-plan "$PLAN_ID" --approval-id "$APPROVAL_ID"
if [ "$(replicas)" = "3" ]; then pass_msg "apply-plan applied scale to 3"; else fail_msg "apply-plan applied scale to 3"; fi
check "scale back after approval" "Applied plan" "$BIN" scale deployment/web -n "$NS" --replicas 2 --yes
wait_web_settled

# --- precondition drift -> conflict ----------------------------------------
PLAN2="$("$BIN" plan scale deployment/web -n "$NS" --replicas 4 -o json | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['data']['plan_id'])")"
APPR2="$("$BIN" approvals approve "$PLAN2" --yes | awk '/approval_id:/{print $2}')"
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" scale deployment/web --replicas=5 >/dev/null
check_exit "apply-plan conflict on drift" 5 "$BIN" apply-plan "$PLAN2" --approval-id "$APPR2"
check "conflict plan marked Conflict" "Status:  Conflict" "$BIN" approvals show "$PLAN2"
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" scale deployment/web --replicas=2 >/dev/null
wait_web_settled

# --- read-only guard --------------------------------------------------------
check_exit "--read-only denies mutations" 6 "$BIN" --read-only scale deployment/web -n "$NS" --replicas 5 --yes
if [ "$(replicas)" = "2" ]; then pass_msg "read-only left replicas unchanged"; else fail_msg "read-only left replicas unchanged"; fi

# --- deny flow --------------------------------------------------------------
PLAN3="$("$BIN" plan scale deployment/web -n "$NS" --replicas 4 -o json | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['data']['plan_id'])")"
check "approvals deny" "Denied plan" "$BIN" approvals deny "$PLAN3" --reason "e2e deny"
check_exit "approve denied plan fails" 5 "$BIN" approvals approve "$PLAN3" --yes

# --- apply / delete ---------------------------------------------------------
cat >"$TMP_DIR/cm.yaml" <<EOF
apiVersion: v1
kind: ConfigMap
metadata:
  name: demo-cm
  namespace: $NS
data:
  hello: world
EOF
check "apply manifest --yes" "Applied plan" "$BIN" apply -f "$TMP_DIR/cm.yaml" --yes
check "get applied ConfigMap" "demo-cm" "$BIN" get configmap demo-cm -n "$NS"
check "delete ConfigMap --yes" "Applied plan" "$BIN" delete configmap/demo-cm -n "$NS" --yes
check_exit "deleted ConfigMap is gone" 4 "$BIN" get configmap demo-cm -n "$NS"

# --- patch / rollout / cordon / taint --------------------------------------
check "patch deployment" "Applied plan" "$BIN" patch deployment/web -n "$NS" -p '{"metadata":{"labels":{"tier":"frontend"}}}' --type merge --yes
if [ "$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get deploy web -o jsonpath='{.metadata.labels.tier}')" = "frontend" ]; then pass_msg "patch label applied"; else fail_msg "patch label applied"; fi
check "rollout restart" "Applied plan" "$BIN" rollout restart deployment/web -n "$NS" --yes
if [ -n "$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get deploy web -o jsonpath='{.spec.template.metadata.annotations.kubectl\.kubernetes\.io/restartedAt}')" ]; then pass_msg "rollout restart annotation present"; else fail_msg "rollout restart annotation present"; fi
check "rollout status" "Deployment/web" "$BIN" rollout status deployment/web -n "$NS"
kubectl --kubeconfig "$KUBECONFIG" -n "$NS" rollout status deployment/web --timeout=120s >/dev/null
POD="$(current_pod)"
check "cordon node" "Applied plan" "$BIN" cordon "$NODE" --yes
if [ "$(kubectl --kubeconfig "$KUBECONFIG" get node "$NODE" -o jsonpath='{.spec.unschedulable}')" = "true" ]; then pass_msg "node cordoned"; else fail_msg "node cordoned"; fi
check "uncordon node" "Applied plan" "$BIN" uncordon "$NODE" --yes
if [ "$(kubectl --kubeconfig "$KUBECONFIG" get node "$NODE" -o jsonpath='{.spec.unschedulable}')" != "true" ]; then pass_msg "node uncordoned"; else fail_msg "node uncordoned"; fi
check "taint node" "Applied plan" "$BIN" taint "$NODE" dedicated=e2e:NoSchedule --yes
if kubectl --kubeconfig "$KUBECONFIG" get node "$NODE" -o jsonpath='{.spec.taints[*].key}' | grep -q dedicated; then pass_msg "node taint applied"; else fail_msg "node taint applied"; fi
check "clear taint via patch" "Applied plan" "$BIN" patch node "$NODE" -p '{"spec":{"taints":null}}' --type merge --yes
check "drain plan dry-run" "evict pod" "$BIN" plan drain "$NODE" --ignore-daemonsets --delete-emptydir-data

# --- exec / cp / port-forward / debug --------------------------------------
set +e
EXEC_OUT="$("$BIN" exec "$POD" -n "$NS" -- sh -c 'echo hello-exec; exit 3' 2>&1)"
EXEC_CODE=$?
set -e
if [ "$EXEC_CODE" -eq 3 ] && grep -q "hello-exec" <<<"$EXEC_OUT"; then pass_msg "exec stdout + non-zero exit code"; else fail_msg "exec stdout + non-zero exit code (exit $EXEC_CODE)"; fi
check "exec json" '"exit_code": 0' "$BIN" exec "$POD" -n "$NS" -o json -- echo json-ok
echo "demo-copy-data" >"$TMP_DIR/cp-src.txt"
check "cp upload" "copied" "$BIN" cp "$TMP_DIR/cp-src.txt" "$NS/$POD:/tmp/demo-copy.txt"
check "cp upload content" "demo-copy-data" "$BIN" exec "$POD" -n "$NS" -- cat /tmp/demo-copy.txt
check "cp download" "copied" "$BIN" cp "$NS/$POD:/tmp/demo-copy.txt" "$TMP_DIR/cp-dst.txt"
if grep -q "demo-copy-data" "$TMP_DIR/cp-dst.txt"; then pass_msg "cp download content matches"; else fail_msg "cp download content matches"; fi
PF_PORT="${FREELENS_E2E_PF_PORT:-$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')}"
if "$BIN" port-forward "pod/$POD" "$PF_PORT:80" -n "$NS" -- sh -c "sleep 1; curl -fsS http://127.0.0.1:$PF_PORT/ >/dev/null" >/dev/null 2>"$TMP_DIR/pf.err"; then
  pass_msg "port-forward wrapper command"
else
  fail_msg "port-forward wrapper command"; head -10 "$TMP_DIR/pf.err" >&2
fi
check "debug ephemeral container" "Applied plan" "$BIN" debug "$POD" -n "$NS" --image busybox:1.36 --yes
if kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get pod "$POD" -o jsonpath='{.spec.ephemeralContainers[*].name}' | grep -q debugger-; then pass_msg "ephemeral container created"; else fail_msg "ephemeral container created"; fi

# --- Helm -------------------------------------------------------------------
mkdir -p "$CHART_DIR/templates"
cat >"$CHART_DIR/Chart.yaml" <<'EOF'
apiVersion: v2
name: demo-chart
version: 0.1.0
appVersion: "1.0"
EOF
cat >"$CHART_DIR/values.yaml" <<'EOF'
message: initial
EOF
cat >"$CHART_DIR/templates/configmap.yaml" <<'EOF'
apiVersion: v1
kind: ConfigMap
metadata:
  name: {{ .Release.Name }}-chart
data:
  message: {{ .Values.message | quote }}
EOF
check "helm install plan/apply" "Applied plan" "$BIN" helm install demo-rel "$CHART_DIR" -n "$NS" --set message=installed --yes
check "helm list" "demo-rel" "$BIN" helm list -n "$NS"
check "helm values" "installed" "$BIN" helm values demo-rel -n "$NS"
check "helm history" "deployed" "$BIN" helm history demo-rel -n "$NS"
check "helm upgrade plan/apply" "Applied plan" "$BIN" helm upgrade demo-rel "$CHART_DIR" -n "$NS" --set message=upgraded --yes
if [ "$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get cm demo-rel-chart -o jsonpath='{.data.message}')" = "upgraded" ]; then pass_msg "helm upgrade applied values"; else fail_msg "helm upgrade applied values"; fi
check "helm rollback plan/apply" "Applied plan" "$BIN" helm rollback demo-rel 1 -n "$NS" --yes
if [ "$(kubectl --kubeconfig "$KUBECONFIG" -n "$NS" get cm demo-rel-chart -o jsonpath='{.data.message}')" = "installed" ]; then pass_msg "helm rollback restored revision"; else fail_msg "helm rollback restored revision"; fi
check "helm uninstall plan/apply" "Applied plan" "$BIN" helm uninstall demo-rel -n "$NS" --yes

# --- approvals / audit ------------------------------------------------------
check "approvals list" "executed" "$BIN" approvals list
check "audit tail" "action_executed" "$BIN" audit tail --limit 20
check "audit export jsonl" '"event":"action_planned"' "$BIN" audit export

# --- MCP write flow (plan -> CLI approval -> change_apply) -----------------
if command -v python3 >/dev/null 2>&1; then
  if python3 "$ROOT/scripts/e2e-mcp-write.py" "$BIN" "$KUBECONFIG" "$NS"; then
    pass_msg "MCP write flow (change_plan -> approve -> change_apply -> pod_exec)"
  else
    fail_msg "MCP write flow (change_plan -> approve -> change_apply -> pod_exec)"
  fi
fi

echo
echo "E2E summary: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
