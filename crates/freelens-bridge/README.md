# freelens-bridge

Local daemon and RPC client that expose `freelens-core` read operations and
the plan/approval/execute workflow over a Unix-domain socket (or a loopback
Windows named pipe behind `cfg(windows)`).

## Protocol

Protocol identifier: `freelens.bridge/v1`. Every message is one newline-delimited
JSON object; a single line may not exceed 1 MiB.

Request:

```json
{
  "protocol": "freelens.bridge/v1",
  "id": "req_...",
  "token": "<contents of bridge.token>",
  "method": "health",
  "params": {}
}
```

- `protocol` must equal `freelens.bridge/v1`.
- `token` must equal the per-launch token in the token file.
- `id` is required and echoed in the response (non-empty string or number).
- `params` is an optional JSON object (missing or `null` means `{}`).

Success response:

```json
{"protocol":"freelens.bridge/v1","id":"req_...","ok":true,"data":{}}
```

Error response:

```json
{"protocol":"freelens.bridge/v1","id":"req_...","ok":false,
 "error":{"code":"invalid_params","message":"...","reason":"InvalidParams"}}
```

Event stream envelope (after the `events.subscribe` success response):

```json
{"protocol":"freelens.bridge/v1","event":"bridge.event",
 "data":{"ts":"...","kind":"client.connected","data":{}}}
```

Validation error codes: `invalid_request`, `protocol_mismatch`, `unauthorized`,
`invalid_params`, `method_not_found`. `approvals.wait` uses `not_found` for a
missing plan and `timeout` for an expired plan or an elapsed wait deadline.
Errors returned from `freelens-core` use `CoreError::reason()` as `code` with the
core error text as `message`.

`BridgeError` exposes `code()`, `reason()`, `exit_code()` and serializes to the
`{code, message, reason}` error shape; its `Remote` variant carries wire errors
returned by a server.

## Methods

| Method | Params | Result |
| --- | --- | --- |
| `hello`, `capabilities` | none | `{protocol, version, bridge_pid, methods, state_dir, socket_path}` |
| `health` | none | `{ok, version, uptime_ms, pending_approvals, clients}` |
| `contexts.list` | `{kubeconfig?}` | array of `ContextInfo` (no credentials) |
| `cluster.summary` | `{context?, kubeconfig?}` | `{identity, summary}` |
| `actions.plan` | `{context?, kubeconfig?, request, client?, expires_seconds?, server_dry_run?}` | `ActionPlan` |
| `approvals.list` | `{limit?, status?}` | `ActionPlan[]` filtered by lowercase status |
| `approvals.get` | `{plan_id}` | `ActionPlan` |
| `approvals.decide` | `{plan_id, decision, decided_by?, reason?}` | `{approval, plan}` for approve; `{plan}` for deny |
| `approvals.wait` | `{plan_id, timeout_seconds?, poll_ms?}` | `ActionPlan` once not pending |
| `actions.execute` | `{plan_id, approval_id, client?, kubeconfig?}` | `ActionExecution` |
| `audit.query` | `{limit?}` | `AuditEvent[]` |
| `events.subscribe` | none | success response, then streamed `bridge.event` lines |

Details:

- `approvals.wait`: `timeout_seconds` defaults to 60 and is capped at 300;
  `poll_ms` defaults to 200. Returns immediately when the plan leaves `Pending`.
  An expired pending plan fails with `code = "timeout"`, `message = "plan expired"`.
  A missing plan fails with `code = "not_found"`.
- `approvals.decide`: `decision` is `approve` or `deny`; `decided_by` defaults
  to `desktop-ui`.
- `actions.plan` and `actions.execute`: connect to the requested context,
  enrich the session identity, run resource discovery and delegate to
  `plan_change` / `execute_plan` with the plan/audit state directory from
  `BridgeConfig::state`. `client` defaults to `bridge`.
- `kubeconfig` parameters override `BridgeConfig::kubeconfig`; otherwise core
  resolves `$KUBECONFIG` / `~/.kube/config`.

## Events

The server broadcasts `BridgeEvent { ts, kind, data }` values:

- `client.connected` / `client.disconnected`: `{client_id, clients}`
- `plan.created`: the created `ActionPlan`
- `approval.decided`: `{plan_id, decision, decided_by, approval?, reason?, plan}`
- `action.executed`: the `ActionExecution`
- `action.failed`: `{plan_id, approval_id, client, code, message}`

`events.subscribe` streams events until the client disconnects or the server
shuts down. Slow subscribers that lag the broadcast buffer skip missed events.

## Security

### Transport and authentication matrix

| Platform | Transport | Address | Peer check | Auth | Status |
| --- | --- | --- | --- | --- | --- |
| Unix (`cfg(unix)`) | Unix-domain socket (`UnixListener`/`UnixStream`) | `socket_path` (default `.../freelens/agent.sock`) | `SO_PEERCRED` (`peer_cred`) UID equals current UID; fails closed | Per-launch 64-hex bearer token | Built and tested |
| Windows (`cfg(windows)`) | Loopback named pipe (`tokio::net::windows::named_pipe`) | `\\.\pipe\freelens-bridge-<fnv1a64(socket_path)>` | No peer UID check; token is the primary authentication | Same per-launch bearer token file | Implemented behind `cfg(windows)`, **untested** here |

- Transport is selected by `src/transport.rs`. On Unix the socket parent
  directory is restricted to `0700`, the socket to `0600`, and the token file
  is written atomically with `0600` via `freelens_core::write_private_file`.
  On Windows the named pipe is loopback-only (`\\.\pipe\...`), and
  `BridgeConfig::socket_path` is used as a display and lock identity rather
  than a filesystem socket.
- Each launch generates a fresh 64-hex-character token from two UUIDv4 values
  and writes it to `bridge.token` next to the socket. Requests without a
  matching token (compared in constant time over the token bytes) are rejected
  with `unauthorized`. Tokens are never logged or echoed in responses.
- On Linux, each accepted connection verifies `SO_PEERCRED` (`peer_cred`) UID
  against the current process UID obtained from `/proc/self`; connections from
  other users are rejected without emitting events. Windows named pipes do not
  expose Unix peer credentials, so no peer UID check is claimed there; the
  bearer token is checked on every request.
- A cross-process lock file `agent.lock` lives next to the socket
  (`<socket parent>/agent.lock`, overridable with
  `FREELENS_BRIDGE_LOCK_PATH`). `start_server` creates it exclusively
  (`create_new`, mode `0600`, JSON `{pid, started_at, socket_path}`). If it
  already exists, the recorded PID is checked via `/proc/<pid>` on Unix (on
  other platforms a parseable lock is conservatively treated as live); a dead
  or malformed lock is removed as stale, while a live owner yields
  `BridgeError::AlreadyRunning` without touching the running bridge's lock,
  socket or token. Concurrent starts for the same path are serialized by this
  lock.
- If the Unix socket already exists at startup, the server probes `health`
  using the adjacent token file. A healthy bridge yields `AlreadyRunning`;
  otherwise the stale socket path is removed and rebound.
- On shutdown the accept loop stops, signals event streams, and removes both
  socket and token files plus `agent.lock`. Dropping `BridgeHandle` signals
  the accept loop and removes the lock immediately (socket/token cleanup
  follows as the loop exits).
- Logging uses `tracing` only (no stdout output). Request validation and secret
  redaction for plans/audit live in `freelens-core`.
- No generic exec or shell RPC is exposed; only the typed methods above.

## Configuration

`BridgeConfig::default_paths()` resolves:

1. `$XDG_RUNTIME_DIR/freelens/agent.sock`
2. else `$XDG_STATE_HOME/freelens/agent.sock`
3. else `$HOME/.local/state/freelens/agent.sock`
4. else the system temp directory's `freelens/agent.sock`

The token path is `bridge.token` in the same directory and state paths come
from `StatePaths::from_env()`. `BridgeConfig::for_state_root(root)` places
`agent.sock`, `bridge.token` and the state root under `root` for hermetic use.
The lock path is available as `BridgeConfig::lock_path()` /
`lock_path_for_socket(&socket_path)` and defaults to `agent.lock` in the
socket directory.

## Client usage

```rust
use serde_json::json;

let handle = freelens_bridge::start_server(cfg.clone()).await?;
let health = freelens_bridge::request(
    &handle.socket_path,
    &handle.token_path,
    "health",
    json!({}),
).await?;
assert!(freelens_bridge::is_running(&handle.socket_path, &handle.token_path).await);
handle.shutdown().await;
```

`request_default` and `wait_for_approval` use the environment default paths.
`request_with_timeout` bounds connect, write and response read together.

## Limitations

- Windows named-pipe transport (`cfg(windows)`) is implemented but cannot be
  compiled or tested in this Linux environment; it is untested on Windows.
  Windows stale-lock detection does not inspect `/proc` and conservatively
  treats parseable locks as live.
- Peer UID verification depends on Linux `/proc/self` metadata and fails closed
  when it cannot be read.
- Token/peer checks protect the local socket; Kubernetes RBAC remains the
  authority for cluster operations, and cluster-dependent methods require a
  reachable API server.
- Requests on one connection are handled sequentially; `events.subscribe`
  takes over its connection and ignores further input.
- On Unix, dropping `BridgeHandle` removes the lock synchronously while the
  accept loop removes socket/token asynchronously; call `shutdown().await`
  when deterministic file cleanup is needed.
