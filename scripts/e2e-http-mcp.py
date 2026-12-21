#!/usr/bin/env python3
"""HTTP MCP smoke checks: loopback bind, token auth, Host/Origin checks and tools/list."""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

if len(sys.argv) != 3:
    print("usage: e2e-http-mcp.py <freelens-bin> <kubeconfig>", file=sys.stderr)
    sys.exit(2)
BIN, KUBECONFIG = sys.argv[1], sys.argv[2]
sock = socket.socket()
sock.bind(("127.0.0.1", 0))
PORT = sock.getsockname()[1]
sock.close()
tmp = tempfile.mkdtemp(prefix="freelens-http-mcp-")
token_file = os.path.join(tmp, "mcp.http.token")
state_dir = os.path.join(tmp, "state")
env = os.environ.copy()
env["KUBECONFIG"] = KUBECONFIG
env["FREELENS_STATE_DIR"] = state_dir
proc = subprocess.Popen(
    [BIN, "mcp", "--transport", "http", "--read-only", "--bind", f"127.0.0.1:{PORT}",
     "--token-file", token_file],
    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env,
)
url = f"http://127.0.0.1:{PORT}/mcp"


def post(payload, headers):
    data = json.dumps(payload).encode()
    req = urllib.request.Request(url, data=data, method="POST")
    for k, v in headers.items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode()


def wait_token():
    deadline = time.time() + 15
    while time.time() < deadline:
        if os.path.exists(token_file) and os.path.getsize(token_file) > 0:
            return
        if proc.poll() is not None:
            raise RuntimeError(f"http mcp exited early: {proc.stderr.read()}")
        time.sleep(0.1)
    raise RuntimeError("token file was not created")


try:
    wait_token()
    mode = os.stat(token_file).st_mode & 0o777
    assert mode == 0o600, f"token file mode {oct(mode)}"
    token = open(token_file).read().strip()
    assert len(token) >= 32
    init = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "e2e-http", "version": "1"}}}
    base = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    assert post(init, base)[0] == 401, "missing bearer must be 401"
    assert post(init, {**base, "Authorization": "Bearer wrong"})[0] == 401
    assert post(init, {**base, "Authorization": f"Bearer {token}", "Host": "evil.example:1234"})[0] == 403
    assert post(init, {**base, "Authorization": f"Bearer {token}", "Origin": "http://evil.example"})[0] == 403
    status, body = post(init, {**base, "Authorization": f"Bearer {token}",
                               "Origin": f"http://127.0.0.1:{PORT}"})
    assert status == 200 and "serverInfo" in body, (status, body[:200])
    tools_req = {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}
    status, body = post(tools_req, {**base, "Authorization": f"Bearer {token}"})
    assert status == 200, (status, body[:200])
    payload = json.loads(body.split("data: ", 1)[1]) if body.startswith("event:") else json.loads(body)
    tools = payload["result"]["tools"]
    assert len(tools) == 15, f"expected 15 read-only HTTP tools, got {len(tools)}"
    assert all(t["annotations"]["readOnlyHint"] is True for t in tools)
    print("HTTP MCP OK", PORT, len(tools))
finally:
    proc.kill()
    try:
        proc.wait(timeout=5)
    except Exception:
        pass
    import shutil
    shutil.rmtree(tmp, ignore_errors=True)
