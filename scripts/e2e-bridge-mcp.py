#!/usr/bin/env python3
"""Bridge and MCP smoke checks: events, wait_seconds approval flow and bridge execution."""
import json
import os
import socket
import subprocess
import sys
import threading
import time

if len(sys.argv) != 4:
    print("usage: e2e-bridge-mcp.py <freelens-bin> <kubeconfig> <namespace>", file=sys.stderr)
    sys.exit(2)
BIN, KUBECONFIG, NS = sys.argv[1], sys.argv[2], sys.argv[3]
RUNTIME = os.environ["XDG_RUNTIME_DIR"]
SOCKET = os.path.join(RUNTIME, "freelens", "agent.sock")
TOKEN_FILE = os.path.join(RUNTIME, "freelens", "bridge.token")
env = os.environ.copy()
env["KUBECONFIG"] = KUBECONFIG


def kubectl(*args):
    return subprocess.run(
        ["kubectl", "--kubeconfig", KUBECONFIG, "-n", NS, *args],
        capture_output=True, text=True,
    )


def cli(*args):
    return subprocess.run([BIN, *args], capture_output=True, text=True, env=env)


# 1. subscribe to bridge events on the Unix socket
token = open(TOKEN_FILE).read().strip()
events = []
sub = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sub.connect(SOCKET)
sub.sendall((json.dumps({"protocol": "freelens.bridge/v1", "token": token, "id": "sub",
                         "method": "events.subscribe", "params": {}}) + "\n").encode())
sub.settimeout(5.0)
ack_buf = b""
while b"\n" not in ack_buf:
    ack_buf += sub.recv(65536)
ack_line, rest = ack_buf.split(b"\n", 1)
ack = json.loads(ack_line.decode())
assert ack.get("ok") is True, ack
pending_rest = rest


def read_events():
    deadline = time.time() + 30
    buffer = pending_rest
    sub.settimeout(0.5)
    while time.time() < deadline:
        try:
            chunk = sub.recv(65536)
        except socket.timeout:
            continue
        except OSError:
            break
        if not chunk:
            break
        buffer += chunk
        while b"\n" in buffer:
            line, buffer = buffer.split(b"\n", 1)
            try:
                msg = json.loads(line.decode())
            except Exception:
                continue
            if msg.get("event") == "bridge.event":
                events.append(msg["data"])


reader = threading.Thread(target=read_events, daemon=True)
reader.start()

# 2. MCP session
proc = subprocess.Popen([BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True, env=env)
counter = 0


def send_request(method, params=None):
    global counter
    counter += 1
    rid = counter
    msg = {"jsonrpc": "2.0", "id": rid, "method": method}
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    return rid


def read_until(rid, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError("MCP stdout closed")
        try:
            msg = json.loads(line)
        except Exception:
            continue
        if msg.get("id") == rid:
            return msg
    raise RuntimeError(f"timeout waiting for MCP id {rid}")


try:
    rid = send_request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "e2e-bridge", "version": "1"}})
    assert read_until(rid)["result"]["serverInfo"]["name"] == "freelens"
    proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
    proc.stdin.flush()
    rid_list = send_request("tools/list", {})
    tools = read_until(rid_list)["result"]["tools"]
    assert len(tools) == 21, len(tools)

    current = int(kubectl("get", "deploy", "web", "-o", "jsonpath={.spec.replicas}").stdout.strip())
    target = current + 1
    rid_plan = send_request("tools/call", {"name": "change_plan", "arguments": {
        "action": "scale", "kind": "deployment", "name": "web",
        "namespace": NS, "replicas": target}})
    plan_res = read_until(rid_plan)["result"]
    assert plan_res["isError"] is False, plan_res
    plan_id = plan_res["structuredContent"]["plan_id"]

    # 3. send change_apply with wait_seconds (blocks until approval); approve via CLI
    rid_apply = send_request("tools/call", {"name": "change_apply", "arguments": {
        "plan_id": plan_id, "wait_seconds": 25}})
    time.sleep(1.0)
    approve = cli("approvals", "approve", plan_id, "--yes")
    assert approve.returncode == 0, approve.stderr
    apply_res = read_until(rid_apply, timeout=30)["result"]
    assert apply_res["isError"] is False, apply_res
    sc = apply_res["structuredContent"]
    assert sc.get("status") == "executed" or sc.get("outcome") == "executed", sc
    replicas = kubectl("get", "deploy", "web", "-o", "jsonpath={.spec.replicas}").stdout.strip()
    assert replicas == str(target), f"expected {target}, got {replicas}"

    restore = cli("scale", "deployment/web", "-n", NS, "--replicas", str(current), "--yes")
    assert restore.returncode == 0, restore.stderr

    # 4. events include plan.created, approval.decided, action.executed
    time.sleep(1.0)
    kinds = {e["kind"] for e in events}
    for expected in ("plan.created", "approval.decided", "action.executed"):
        assert expected in kinds, f"missing bridge event {expected}: {kinds}"

    # 5. bridge auth rejection (wrong token)
    raw = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    raw.connect(SOCKET)
    raw.sendall((json.dumps({"protocol": "freelens.bridge/v1", "token": "wrong", "id": "x",
                             "method": "health", "params": {}}) + "\n").encode())
    resp = json.loads(raw.makefile("r").readline())
    assert resp.get("ok") is False, resp
    raw.close()
    print("Bridge+MCP wait flow OK", plan_id, sorted(kinds))
finally:
    try:
        sub.close()
    except Exception:
        pass
    proc.kill()
    try:
        proc.wait(timeout=5)
    except Exception:
        pass
