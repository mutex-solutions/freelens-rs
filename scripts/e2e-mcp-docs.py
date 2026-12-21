#!/usr/bin/env python3
"""MCP smoke checks: resources, prompts, elicitation schema and fallback."""
import json
import os
import subprocess
import sys
import time

if len(sys.argv) != 3:
    print("usage: e2e-mcp-docs.py <freelens-bin> <kubeconfig>", file=sys.stderr)
    sys.exit(2)
BIN, KUBECONFIG = sys.argv[1], sys.argv[2]
env = os.environ.copy()
env["KUBECONFIG"] = KUBECONFIG
proc = subprocess.Popen([BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True, env=env)
counter = 0


def rpc(method, params=None, notify=False):
    global counter
    msg = {"jsonrpc": "2.0", "method": method}
    if not notify:
        counter += 1
        msg["id"] = counter
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    if notify:
        return None
    while True:
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError(f"MCP closed while waiting for {method}: {proc.stderr.read()[:500]}")
        try:
            reply = json.loads(line)
        except Exception:
            continue
        if reply.get("id") == counter:
            return reply


try:
    init = rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                              "clientInfo": {"name": "e2e-mcp-docs", "version": "1"}})
    assert init["result"]["serverInfo"]["name"] == "freelens", init
    caps = init["result"]["capabilities"]
    assert "resources" in caps and "prompts" in caps, caps
    rpc("notifications/initialized", notify=True)

    tools = rpc("tools/list", {})["result"]["tools"]
    assert len(tools) == 21, len(tools)
    apply_tool = next(t for t in tools if t["name"] == "change_apply")
    props = apply_tool["inputSchema"]["properties"]
    assert "wait_seconds" in props, props.keys()
    assert "elicitation" in props, props.keys()
    etype = props["elicitation"]["type"]
    assert etype == "boolean" or (isinstance(etype, list) and "boolean" in etype), props["elicitation"]
    helm_apply = next(t for t in tools if t["name"] == "helm_apply")
    assert "elicitation" in helm_apply["inputSchema"]["properties"]

    resources = rpc("resources/list", {})["result"]["resources"]
    uris = {r["uri"] for r in resources}
    assert "freelens://docs/skill/freelens" in uris, uris
    assert "freelens://docs/skill/freelens-diagnose" in uris, uris
    assert "freelens://docs/workflow/approvals" in uris, uris
    assert "freelens://docs/schema/cli" in uris, uris
    templates = rpc("resources/templates/list", {})["result"]["resourceTemplates"]
    assert any(t["uriTemplate"] == "freelens://docs/skill/{name}" for t in templates), templates

    read = rpc("resources/read", {"uri": "freelens://docs/skill/freelens"})["result"]
    text = "\n".join(c.get("text", "") for c in read["contents"])
    assert "Freelens Kubernetes Workflow" in text, text[:120]
    read = rpc("resources/read", {"uri": "freelens://docs/workflow/approvals"})["result"]
    approval_text = "\n".join(c.get("text", "") for c in read["contents"])
    assert "approval" in approval_text.lower() and "elicitation" in approval_text.lower(), approval_text[:200]

    prompts = rpc("prompts/list", {})["result"]["prompts"]
    names = {p["name"] for p in prompts}
    assert {"diagnose_workload", "plan_change"} <= names, names
    got = rpc("prompts/get", {"name": "diagnose_workload", "arguments": {
        "namespace": "freelens-platform", "workload": "deployment/web"}})["result"]
    assert got["messages"], got
    bad = rpc("prompts/get", {"name": "diagnose_workload", "arguments": {"namespace": "", "workload": ""}})
    assert "error" in bad, bad

    # Unknown resource -> JSON-RPC error
    unknown = rpc("resources/read", {"uri": "freelens://docs/nope"})
    assert "error" in unknown, unknown
    print("MCP docs smoke OK", len(resources), len(prompts))
finally:
    proc.kill()
    try:
        proc.wait(timeout=5)
    except Exception:
        pass
