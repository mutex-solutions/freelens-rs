//! Contract tests for the `freelens` CLI and MCP stdio surface.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_freelens"))
}

fn run(args: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let mut command = Command::new(binary());
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run freelens")
}

const SAMPLE_KUBECONFIG: &str = r#"
apiVersion: v1
kind: Config
current-context: dev
clusters:
- name: dev-cluster
  cluster:
    server: https://dev.example.invalid:6443
- name: prod-cluster
  cluster:
    server: https://prod.example.invalid:6443
users:
- name: dev-user
  user:
    token: super-secret-token
- name: prod-user
  user:
    token: super-secret-token
contexts:
- name: dev
  context:
    cluster: dev-cluster
    user: dev-user
    namespace: development
- name: prod
  context:
    cluster: prod-cluster
    user: prod-user
"#;

fn assert_help_labels(args: &[&str], labels: &[(&str, &str)]) {
    let output = run(args, &[("COLUMNS", "200")]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for &(command, label) in labels {
        let entry = stdout
            .lines()
            .find(|line| line.split_whitespace().next() == Some(command))
            .unwrap_or_else(|| panic!("missing {command} in help for {args:?}"));
        assert!(entry.contains(label), "expected {label}: {entry}");
    }
}

#[test]
fn root_help_distinguishes_gitops_status_from_writes() {
    assert_help_labels(
        &["--help"],
        &[("gitops", "read-only status"), ("gitops", "approval-gated")],
    );
}

#[test]
fn gitops_help_labels_status_and_mutations() {
    assert_help_labels(
        &["gitops", "--help"],
        &[
            ("status", "read-only"),
            ("reconcile", "approval-gated"),
            ("sync", "approval-gated"),
            ("refresh", "approval-gated"),
        ],
    );
}

#[test]
fn version_json_has_client_version() {
    let output = run(&["version", "-o", "json"], &[]);
    assert!(output.status.success());
    let body: Value = serde_json::from_slice(&output.stdout).expect("json version");
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["client"], "freelens");
    assert!(body["data"]["clientVersion"].is_string());
}

#[test]
fn schema_json_lists_read_only_commands_and_mcp_tools() {
    let output = run(&["schema", "--json"], &[]);
    assert!(output.status.success());
    let body: Value = serde_json::from_slice(&output.stdout).expect("json schema");
    assert_eq!(body["schema"], "freelens.cli/v1");
    assert_eq!(body["safety"]["mutating_commands"], true);
    assert!(
        body["safety"]["approval_flow"]
            .as_str()
            .unwrap_or("")
            .contains("approval")
    );
    let commands = body["commands"].as_array().expect("commands array");
    assert!(commands.iter().any(|c| c["name"] == "get"));
    assert!(commands.iter().any(|c| c["name"] == "diagnose"));
    let read_tools = body["mcp"]["read_tools"]
        .as_array()
        .expect("mcp read tools");
    assert!(read_tools.iter().any(|t| t == "resources_search"));
    assert!(read_tools.iter().any(|t| t == "workload_diagnose"));
    let write_tools = body["mcp"]["write_tools"]
        .as_array()
        .expect("mcp write tools");
    assert!(write_tools.iter().any(|t| t == "change_plan"));
    assert!(write_tools.iter().any(|t| t == "change_apply"));
    assert!(write_tools.iter().any(|t| t == "pod_exec"));
    let transports = body["mcp"]["transports"]
        .as_array()
        .expect("mcp transports");
    assert!(
        transports
            .iter()
            .any(|t| t.as_str().unwrap_or("").contains("http"))
    );
    let commands = body["commands"].as_array().expect("commands");
    for expected in [
        "daemon",
        "bridge",
        "gitops",
        "gateway",
        "security",
        "cost",
        "extensions",
        "plugin",
    ] {
        assert!(
            commands
                .iter()
                .any(|c| c["name"].as_str().is_some_and(|n| n.starts_with(expected))),
            "missing schema command {expected}"
        );
    }
}

#[test]
fn contexts_use_kubeconfig_without_leaking_tokens() {
    let file = tempfile::NamedTempFile::new().expect("temp kubeconfig");
    std::fs::write(file.path(), SAMPLE_KUBECONFIG).expect("write kubeconfig");
    let path = file.path().to_str().expect("utf8 path");
    let output = run(
        &["--kubeconfig", path, "contexts", "list", "-o", "json"],
        &[],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("super-secret-token"));
    let contexts: Value = serde_json::from_str(&stdout).expect("json contexts");
    let contexts = contexts.as_array().expect("array");
    assert_eq!(contexts.len(), 2);
    let dev = contexts.iter().find(|c| c["name"] == "dev").expect("dev");
    assert_eq!(dev["current"], true);
    assert_eq!(dev["namespace"], "development");

    let current = run(&["--kubeconfig", path, "contexts", "current"], &[]);
    assert!(current.status.success());
    assert_eq!(String::from_utf8_lossy(&current.stdout).trim(), "dev");

    let table = run(&["--kubeconfig", path, "contexts", "list"], &[]);
    assert!(table.status.success());
    let table_text = String::from_utf8_lossy(&table.stdout);
    assert!(table_text.contains("dev"));
    assert!(table_text.contains("*"));
}

#[test]
fn agent_install_dry_run_plans_without_writing() {
    let home = tempfile::tempdir().expect("temp home");
    let bin_dir = home.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let fake_claude = bin_dir.join("claude");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 1\n").expect("fake claude");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&fake_claude)
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_claude, permissions).expect("chmod");
    }
    let path_env = format!("{}:/usr/bin:/bin", bin_dir.to_str().expect("utf8 bin dir"));
    let home_str = home.path().to_str().expect("utf8 home");
    let data_dir = home.path().join("data");
    let output = run(
        &["agent", "install", "claude", "--json"],
        &[
            ("HOME", home_str),
            ("XDG_DATA_HOME", data_dir.to_str().expect("utf8 data")),
            ("PATH", &path_env),
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("json report");
    assert_eq!(report["agent"], "claude");
    assert_eq!(report["status"], "planned");
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["applied"], false);
    assert!(
        !home
            .path()
            .join(".claude/skills/freelens/SKILL.md")
            .exists(),
        "dry-run must not create skill files"
    );
    assert!(
        !home.path().join(".claude.json").exists(),
        "dry-run must not modify agent config"
    );
}

#[test]
fn bundled_skill_agent_install_examples_preview_without_writing() {
    let skill = freelens_skills::find("freelens").expect("freelens skill");
    let examples: Vec<&str> = skill
        .content
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.starts_with("freelens agent install "))
        .collect();
    let mut previewed = Vec::new();
    for example in examples {
        let args: Vec<&str> = example.split_whitespace().skip(1).collect();
        for agent in args[2].split('|') {
            let home = tempfile::tempdir().expect("temp home");
            let home_str = home.path().to_str().expect("utf8 home");
            let mut args = args.clone();
            args[2] = agent;
            args.push("--json");
            let output = Command::new(binary())
                .args(&args)
                .env("HOME", home_str)
                .env("PATH", home_str)
                .env_remove("DSH_PROFILE")
                .env_remove("XDG_DATA_HOME")
                .env_remove("CODEX_HOME")
                .env_remove("CLAUDE_CONFIG_DIR")
                .output()
                .expect("run freelens");
            assert!(
                output.status.success(),
                "{example} ({agent}): {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Value = serde_json::from_slice(&output.stdout).expect("json report");
            assert_eq!(report["dry_run"], true, "{example} ({agent})");
            assert_eq!(report["applied"], false, "{example} ({agent})");
            let written = std::fs::read_dir(home.path()).expect("read home").count();
            assert_eq!(written, 0, "{example} ({agent}) wrote files");
            previewed.push(agent);
        }
    }
    previewed.sort_unstable();
    assert_eq!(previewed, ["claude", "codex", "dsh"]);
}

#[test]
fn bundled_skill_gitops_examples_parse_and_keep_human_approval() {
    let skill = freelens_skills::find("freelens").expect("freelens skill");
    let rule = skill
        .content
        .lines()
        .find(|line| line.contains("gitops reconcile"))
        .expect("GitOps guidance");
    assert!(!rule.contains("--yes"), "agents must not self-approve");
    for needle in ["`--no-input`", "exit 6", "human approval"] {
        assert!(rule.contains(needle), "GitOps guidance missing: {needle}");
    }

    let home = tempfile::tempdir().expect("temp home");
    let kubeconfig = home.path().join("config");
    std::fs::write(
        &kubeconfig,
        SAMPLE_KUBECONFIG.replace("https://dev.example.invalid:6443", "https://127.0.0.1:1"),
    )
    .expect("write kubeconfig");
    let mut actions = Vec::new();
    for example in rule
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.starts_with("freelens gitops "))
    {
        let words: Vec<&str> = example.split_whitespace().skip(1).collect();
        let alternatives = words
            .iter()
            .find(|word| word.contains('|'))
            .copied()
            .unwrap_or(words[1]);
        for alternative in alternatives.split('|') {
            let args: Vec<&str> = words
                .iter()
                .map(|word| match *word {
                    "NS/NAME" => "demo/app",
                    word if word == alternatives => alternative,
                    word => word,
                })
                .chain(["--no-input"])
                .collect();
            let output = Command::new(binary())
                .args(&args)
                .env("HOME", home.path())
                .env("KUBECONFIG", &kubeconfig)
                .env("FREELENS_STATE_DIR", home.path().join("state"))
                .output()
                .expect("run freelens");
            // Exit 1 means the arguments were accepted and only the closed port failed.
            assert_eq!(
                output.status.code(),
                Some(1),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        actions.push(words[1]);
    }
    assert_eq!(actions, ["reconcile", "sync", "refresh"]);
}

#[test]
fn tui_refuses_non_tty() {
    let output = Command::new(binary())
        .arg("tui")
        .stdin(Stdio::null())
        .output()
        .expect("run tui");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("requires a TTY"), "stderr: {stderr}");
}

fn send(line: &Value) -> String {
    format!("{}\n", serde_json::to_string(line).expect("json line"))
}

#[test]
fn mcp_stdio_lists_tools_and_answers_contexts() {
    let file = tempfile::NamedTempFile::new().expect("temp kubeconfig");
    std::fs::write(file.path(), SAMPLE_KUBECONFIG).expect("write kubeconfig");
    let kubeconfig = file.path().to_str().expect("utf8 path").to_string();

    let mut child = Command::new(binary())
        .arg("mcp")
        .env("KUBECONFIG", &kubeconfig)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"contract-test","version":"1.0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"contexts_list","arguments":{}}}),
    ];
    for request in &requests {
        stdin
            .write_all(send(request).as_bytes())
            .expect("write request");
    }
    stdin.flush().expect("flush");

    let mut responses = std::collections::HashMap::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while responses.len() < 3 && std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                if let Ok(message) = serde_json::from_str::<Value>(&line)
                    && let Some(id) = message.get("id").and_then(Value::as_u64)
                {
                    responses.insert(id, message);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(stdin);
    let _ = reader.join();

    let initialize = responses.get(&1).expect("initialize response");
    assert_eq!(initialize["result"]["serverInfo"]["name"], "freelens");

    let tools = responses.get(&2).expect("tools/list response")["result"]["tools"]
        .as_array()
        .expect("tools array")
        .clone();
    assert_eq!(tools.len(), 21);
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in [
        "resources_search",
        "logs_get",
        "workload_diagnose",
        "helm_list",
        "rollout_status",
        "change_plan",
        "change_apply",
        "approval_status",
        "pod_exec",
        "helm_plan",
        "helm_apply",
    ] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or("");
        let read_only = tool["annotations"]["readOnlyHint"]
            .as_bool()
            .unwrap_or(false);
        if matches!(name, "change_apply" | "pod_exec" | "helm_apply") {
            assert!(!read_only, "{name} must not be readOnlyHint");
            assert_eq!(tool["annotations"]["destructiveHint"], true);
        } else {
            assert!(read_only, "{name} must be readOnlyHint");
        }
    }

    let call = responses.get(&3).expect("contexts_list response");
    assert_eq!(call["result"]["isError"], false);
    let structured = &call["result"]["structuredContent"];
    assert_eq!(structured["ok"], true);
    assert_eq!(structured["count"], 2);
    let serialized = serde_json::to_string(structured).expect("serialize");
    assert!(!serialized.contains("super-secret-token"));
}

#[test]
fn read_only_blocks_mutations_without_connecting() {
    let output = run(
        &[
            "--read-only",
            "scale",
            "deployment/web",
            "--replicas",
            "2",
            "--yes",
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(6));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("read-only"), "stderr: {stderr}");

    let exec = run(&["--read-only", "exec", "pod-a", "--", "echo", "hi"], &[]);
    assert_eq!(exec.status.code(), Some(6));
}

#[test]
fn approvals_and_audit_use_private_state_dir() {
    let state = tempfile::tempdir().expect("temp state");
    let state_str = state.path().to_str().expect("utf8 state");
    let list = run(
        &["approvals", "list", "-o", "json"],
        &[("FREELENS_STATE_DIR", state_str)],
    );
    assert!(
        list.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let body: Value = serde_json::from_slice(&list.stdout).expect("json list");
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"], json!([]));

    let audit = run(
        &["audit", "tail", "-o", "json"],
        &[("FREELENS_STATE_DIR", state_str)],
    );
    assert!(audit.status.success());
    let body: Value = serde_json::from_slice(&audit.stdout).expect("json audit");
    assert_eq!(body["data"], json!([]));

    let missing = run(
        &["approvals", "show", "plan_missing"],
        &[("FREELENS_STATE_DIR", state_str)],
    );
    assert_eq!(missing.status.code(), Some(4));
}

#[test]
fn schema_lists_phase2_commands() {
    let output = run(&["schema", "--json"], &[]);
    assert!(output.status.success());
    let body: Value = serde_json::from_slice(&output.stdout).expect("json schema");
    let commands = body["commands"].as_array().expect("commands");
    let names: Vec<&str> = commands.iter().filter_map(|c| c["name"].as_str()).collect();
    for expected in [
        "apply",
        "delete",
        "scale",
        "rollout",
        "patch",
        "edit",
        "plan",
        "apply-plan",
        "exec",
        "cp",
        "port-forward",
        "helm",
        "approvals",
        "audit",
    ] {
        assert!(
            names.iter().any(|n| n.starts_with(expected)),
            "missing command {expected}"
        );
    }
}

#[test]
fn mcp_read_only_hides_write_tools() {
    let file = tempfile::NamedTempFile::new().expect("temp kubeconfig");
    std::fs::write(file.path(), SAMPLE_KUBECONFIG).expect("write kubeconfig");
    let kubeconfig = file.path().to_str().expect("utf8 path").to_string();
    let mut child = Command::new(binary())
        .args(["mcp", "--read-only"])
        .env("KUBECONFIG", &kubeconfig)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"contract-test","version":"1.0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
    ] {
        stdin
            .write_all(send(&request).as_bytes())
            .expect("write request");
    }
    stdin.flush().expect("flush");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut tools: Option<Vec<Value>> = None;
    while tools.is_none() && std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                if let Ok(message) = serde_json::from_str::<Value>(&line)
                    && message.get("id").and_then(Value::as_u64) == Some(2)
                {
                    tools = message["result"]["tools"].as_array().cloned();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(stdin);
    let _ = reader.join();
    let tools = tools.expect("tools/list response");
    assert_eq!(tools.len(), 15);
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for write_tool in [
        "change_plan",
        "change_apply",
        "approval_status",
        "pod_exec",
        "helm_plan",
        "helm_apply",
    ] {
        assert!(
            !names.contains(&write_tool),
            "write tool {write_tool} leaked in read-only mode"
        );
    }
    for tool in &tools {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
}
