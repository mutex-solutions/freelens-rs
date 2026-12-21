#!/usr/bin/env python3
"""MCP write-flow E2E: plan -> human CLI approval -> approval_status -> change_apply."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

if len(sys.argv) != 4:
    print("usage: e2e-mcp-write.py <freelens-bin> <kubeconfig> <namespace>", file=sys.stderr)
    sys.exit(2)
BIN, KUBECONFIG, NS = sys.argv[1], sys.argv[2], sys.argv[3]
INHERITED_STATE = os.environ.get("FREELENS_STATE_DIR")
STATE = INHERITED_STATE or tempfile.mkdtemp(prefix="freelens-mcp-write-")
OWNS_STATE = INHERITED_STATE is None
env = os.environ.copy()
env["KUBECONFIG"] = KUBECONFIG
env["FREELENS_STATE_DIR"] = STATE

proc = subprocess.Popen(
    [BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    stderr=subprocess.PIPE, text=True, env=env,
)
counter = 0


def rpc(method, params=None):
    global counter
    counter += 1
    rid = counter
    msg = {"jsonrpc": "2.0", "id": rid, "method": method}
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    deadline = time.time() + 45
    while time.time() < deadline:
        line = proc.stdout.readline()
        if not line:
            break
        try:
            resp = json.loads(line)
        except Exception:
            continue
        if resp.get("id") == rid:
            return resp
    raise RuntimeError(f"timeout waiting for {method}")


def notify(method, params=None):
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()


def call(name, arguments):
    resp = rpc("tools/call", {"name": name, "arguments": arguments})
    if "error" in resp:
        raise RuntimeError(f"{name} protocol error: {resp['error']}")
    return resp["result"]


def cli(*args):
    return subprocess.run([BIN, *args], env=env, capture_output=True, text=True)


def kubectl(*args):
    return subprocess.run(
        ["kubectl", "--kubeconfig", KUBECONFIG, "-n", NS, *args],
        capture_output=True, text=True,
    )


def approval_id_from(stdout):
    for line in stdout.splitlines():
        if line.startswith("approval_id:"):
            return line.split()[1]
    raise RuntimeError("approval_id not printed")


try:
    init = rpc("initialize", {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "e2e-mcp-write", "version": "1"},
    })
    assert init["result"]["serverInfo"]["name"] == "freelens"
    notify("notifications/initialized")
    tools = [t["name"] for t in rpc("tools/list", {})["result"]["tools"]]
    assert len(tools) == 21, f"expected 21 MCP tools, got {len(tools)}"
    assert {"change_plan", "change_apply", "approval_status", "pod_exec"} <= set(tools)

    current_replicas = int(kubectl("get", "deploy", "web", "-o", "jsonpath={.spec.replicas}").stdout.strip())
    target_replicas = current_replicas + 1
    res = call("change_plan", {
        "action": "scale", "kind": "deployment", "name": "web",
        "namespace": NS, "replicas": target_replicas,
    })
    assert res["isError"] is False, res
    sc = res["structuredContent"]
    assert sc["status"] == "approval_required", sc
    plan_id = sc["plan_id"]

    res = call("change_apply", {"plan_id": plan_id})
    assert res["isError"] is False and res["structuredContent"]["status"] == "approval_required"
    status = call("approval_status", {"plan_id": plan_id})["structuredContent"]
    assert status["status"] == "pending" and not status.get("approval_id"), status

    approved = cli("approvals", "approve", plan_id, "--yes")
    assert approved.returncode == 0, approved.stderr
    approval_id = approval_id_from(approved.stdout)
    status = call("approval_status", {"plan_id": plan_id})["structuredContent"]
    assert status["status"] == "approved" and status.get("approval_id") == approval_id

    res = call("change_apply", {"plan_id": plan_id})
    assert res["isError"] is False
    assert res["structuredContent"]["status"] in ("approval_required", "approval_id_required")
    res = call("change_apply", {"plan_id": plan_id, "approval_id": "appr_wrong"})
    assert res["isError"] is False
    assert res["structuredContent"]["status"] in ("approval_required", "approval_id_required")

    res = call("change_apply", {"plan_id": plan_id, "approval_id": approval_id})
    assert res["isError"] is False, res
    sc = res["structuredContent"]
    assert sc.get("status") == "executed" or sc.get("outcome") == "executed", sc
    replicas = kubectl("get", "deploy", "web", "-o", "jsonpath={.spec.replicas}").stdout.strip()
    assert replicas == str(target_replicas), f"expected replicas {target_replicas}, got {replicas}"

    restore = cli("scale", "deployment/web", "-n", NS, "--replicas", str(current_replicas), "--yes")
    assert restore.returncode == 0, restore.stderr

    pods = json.loads(kubectl("get", "pods", "-l", "app=web", "-o", "json").stdout)["items"]
    running = [
        p["metadata"]["name"] for p in pods
        if p.get("status", {}).get("phase") == "Running"
        and not p.get("metadata", {}).get("deletionTimestamp")
    ]
    assert running, "no running web pod"
    res = call("pod_exec", {
        "pod": running[0], "namespace": NS, "argv": ["echo", "mcp-exec-ok"],
    })
    assert res["isError"] is False, res
    exec_plan = res["structuredContent"]["plan_id"]
    approved2 = cli("approvals", "approve", exec_plan, "--yes")
    assert approved2.returncode == 0, approved2.stderr
    approval2 = approval_id_from(approved2.stdout)
    res = call("change_apply", {"plan_id": exec_plan, "approval_id": approval2})
    assert res["isError"] is False, res
    assert "mcp-exec-ok" in json.dumps(res["structuredContent"].get("result", {})), res

    assert call("helm_list", {"namespace": NS})["isError"] is False
    res = call("rollout_status", {
        "kind": "deployment", "name": "web", "namespace": NS,
    })
    assert res["isError"] is False, res
    assert call("cluster_summary", {})["isError"] is False

    audit = cli("audit", "tail", "--limit", "80", "-o", "json")
    assert audit.returncode == 0, audit.stderr
    events = json.loads(audit.stdout)["data"]
    assert any(e.get("plan_id") == plan_id and e.get("event") == "action_executed" for e in events)
    assert any(e.get("client") == "mcp" for e in events)
    print("MCP write flow OK")
finally:
    proc.kill()
    try:
        proc.wait(timeout=5)
    except Exception:
        pass
    if OWNS_STATE:
        shutil.rmtree(STATE, ignore_errors=True)
