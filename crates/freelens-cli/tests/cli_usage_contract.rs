//! Contract tests for documented output formats, flags and exit codes.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_freelens"))
        .args(args)
        .env("HOME", home)
        .env("KUBECONFIG", home.join("kubeconfig"))
        .env("FREELENS_STATE_DIR", home.join("state"))
        .env("FREELENS_PLUGINS_DIR", home.join("plugins"))
        .env("FREELENS_EXTENSIONS_DIR", home.join("extensions"))
        .env_remove("DSH_PROFILE")
        .output()
        .expect("run freelens")
}

fn assert_failure(output: &Output, code: i32, message: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "stderr: {stderr}");
    assert!(stderr.contains(message), "stderr: {stderr}");
    assert!(output.stdout.is_empty());
}

fn write_kubeconfig(home: &Path, address: &str) {
    std::fs::write(
        home.join("kubeconfig"),
        format!(
            r#"
apiVersion: v1
kind: Config
current-context: test
clusters:
- name: test
  cluster:
    server: http://{address}
users:
- name: test
  user: {{}}
contexts:
- name: test
  context:
    cluster: test
    user: test
"#
        ),
    )
    .expect("write kubeconfig");
}

#[test]
fn invalid_output_is_rejected_before_connecting() {
    let home = tempfile::tempdir().expect("temp home");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    listener.set_nonblocking(true).expect("nonblocking");
    let address = listener.local_addr().expect("address");
    write_kubeconfig(home.path(), &address.to_string());

    let mut failures = Vec::new();
    for command in [
        "get pods",
        "get pods --watch",
        "describe pod/web",
        "logs web",
        "events",
        "events --watch",
        "top pod",
        "auth can-i get pods",
        "api-resources",
        "api-versions",
        "explain pods",
        "diagnose deployment/web",
        "info",
        "doctor",
        "gitops status",
        "scale deployment/web --replicas 2 --yes",
        "delete pod/web --yes",
        "plan scale deployment/web --replicas 2",
        "exec web -- true",
        "cp web:/tmp/a copied",
        "schema",
    ] {
        let mut args = vec!["--request-timeout", "1s", "-o", "bogus"];
        args.extend(command.split_whitespace());
        let output = run(home.path(), &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let accepted = listener.accept();
        let contacted = !matches!(&accepted, Err(err) if err.kind() == ErrorKind::WouldBlock);
        if output.status.code() != Some(2)
            || !stderr.contains("unsupported output format")
            || !output.stdout.is_empty()
            || contacted
        {
            failures.push(format!(
                "{command}: exit {:?}, contacted API {contacted}",
                output.status.code()
            ));
        }
        while listener.accept().is_ok() {}
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn text_only_commands_accept_text_output() {
    let home = tempfile::tempdir().expect("temp home");
    write_kubeconfig(home.path(), "127.0.0.1:1");
    for command in ["attach web", "port-forward web 0:80"] {
        let mut args = vec!["--request-timeout", "1s", "-o", "text"];
        args.extend(command.split_whitespace());
        let output = run(home.path(), &args);
        assert_failure(&output, 1, "reason: KubernetesClientError");
    }
}

#[test]
fn text_output_matches_the_default() {
    let home = tempfile::tempdir().expect("temp home");
    write_plan(home.path(), "plan_text", "2026-01-01T00:00:00Z");
    let default = run(home.path(), &["approvals", "list"]);
    let text = run(home.path(), &["approvals", "list", "-o", "text"]);
    assert!(default.status.success());
    assert!(text.status.success());
    assert_eq!(text.stdout, default.stdout);
}

#[test]
fn documented_output_formats_are_accepted() {
    let home = tempfile::tempdir().expect("temp home");
    let output = run(home.path(), &["schema", "--json"]);
    let schema: Value = serde_json::from_slice(&output.stdout).expect("json schema");
    let global: BTreeSet<&str> = schema["output"]["formats"]
        .as_array()
        .expect("formats")
        .iter()
        .map(|format| format.as_str().expect("format string"))
        .collect();
    let advertised: BTreeSet<&str> = schema["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .flat_map(|command| [&command["output"], &command["list_output"]])
        .filter_map(Value::as_str)
        .flat_map(|formats| formats.split('|'))
        .collect();
    assert_eq!(advertised, global);

    let help = run(home.path(), &["--help"]);
    let help = String::from_utf8_lossy(&help.stdout);
    let help = help
        .lines()
        .find(|line| line.contains("Output format:"))
        .expect("output help");
    for format in global {
        let output = run(home.path(), &["version", "-o", format]);
        assert!(output.status.success(), "rejected {format}");
        assert!(help.contains(format), "help omits {format}: {help}");
    }
}

#[test]
fn schema_documents_dry_run_and_approvals_list_formats() {
    let home = tempfile::tempdir().expect("temp home");
    let output = run(home.path(), &["schema", "--json"]);
    assert!(output.status.success());
    let schema: Value = serde_json::from_slice(&output.stdout).expect("json schema");
    let flags = schema["global_flags"].as_array().expect("global flags");
    assert!(flags.contains(&json!("--dry-run <client|server>")));
    let approvals = schema["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .find(|command| command["name"] == "approvals list|show|approve|deny")
        .expect("approvals command");
    assert_eq!(approvals["output"], "table|json|yaml");
    assert_eq!(approvals["list_output"], "table|json|yaml|name|ndjson");
}

#[test]
fn unknown_plugin_or_extension_exits_not_found() {
    let home = tempfile::tempdir().expect("temp home");
    for args in [
        ["plugin", "get", "missing"],
        ["plugin", "render", "missing"],
        ["plugin", "run", "missing"],
        ["plugin", "remove", "missing"],
        ["extensions", "remove", "missing"],
    ] {
        let output = run(home.path(), &args);
        assert_failure(&output, 4, "\"missing\"");
        assert!(String::from_utf8_lossy(&output.stderr).contains("reason: NotFound"));
    }
}

#[test]
fn extension_core_errors_keep_their_exit_code() {
    let home = tempfile::tempdir().expect("temp home");
    let extension = home.path().join("extensions/synthetic");
    std::fs::create_dir_all(&extension).expect("extension dir");
    let manifest = json!({
        "name": "synthetic",
        "version": "1.0.0",
        "description": "fixture",
        "permissions": ["cluster.read"]
    });
    std::fs::write(
        extension.join("freelens-extension.json"),
        manifest.to_string(),
    )
    .expect("write manifest");
    let enabled = run(home.path(), &["extensions", "enable", "synthetic"]);
    assert!(enabled.status.success());
    let args = ["extensions", "broker", "synthetic", "contexts.list"];

    let output = run(home.path(), &args);
    assert_failure(&output, 2, "kubeconfig error");
    assert!(String::from_utf8_lossy(&output.stderr).contains("reason: InvalidArgument"));
}

#[test]
fn missing_or_invalid_dsh_profile_is_usage_error() {
    let home = tempfile::tempdir().expect("temp home");
    for action in ["install", "uninstall", "status"] {
        let output = run(home.path(), &["agent", action, "dsh"]);
        assert_failure(&output, 2, "DSH requires a profile");
    }
    let output = run(
        home.path(),
        &["agent", "status", "dsh", "--profile", "bad/name"],
    );
    assert_failure(&output, 2, "invalid DSH profile name");
}

fn write_plan(home: &Path, id: &str, created_at: &str) {
    let plans = home.join("state/plans");
    std::fs::create_dir_all(&plans).expect("plans dir");
    let plan = json!({
        "plan_id": id,
        "plan_hash": "synthetic",
        "created_at": created_at,
        "expires_at": "2026-01-01T00:05:00Z",
        "requester": null,
        "client": null,
        "context": {
            "context": "test", "cluster": "test", "server": "http://127.0.0.1:1",
            "user": null, "namespace": "default", "cluster_uid": null,
            "server_version": null, "principal": null
        },
        "request": {
            "action": "scale", "kind": "deployment", "name": "web",
            "namespace": "shop", "replicas": 3
        },
        "targets": [],
        "preconditions": [],
        "diff": "",
        "risk": "medium",
        "summary": "scale web",
        "status": "pending"
    });
    std::fs::write(plans.join(format!("{id}.json")), plan.to_string()).expect("write plan");
}

#[test]
fn approvals_list_honors_name_and_ndjson() {
    let home = tempfile::tempdir().expect("temp home");
    write_plan(home.path(), "plan_old", "2026-01-01T00:00:00Z");
    write_plan(home.path(), "plan_new", "2026-01-01T00:01:00Z");

    let json = run(home.path(), &["approvals", "list", "-o", "json"]);
    let body: Value = serde_json::from_slice(&json.stdout).expect("json list");
    let plans = body["data"].as_array().expect("plans");
    assert_eq!(plans.len(), 2, "fixture must load: {body}");

    let names = run(home.path(), &["approvals", "list", "-o", "name"]);
    assert!(names.status.success());
    assert_eq!(
        String::from_utf8_lossy(&names.stdout),
        "plan_new\nplan_old\n"
    );

    let ndjson = run(home.path(), &["approvals", "list", "-o", "ndjson"]);
    assert!(ndjson.status.success());
    let lines: Vec<Value> = String::from_utf8_lossy(&ndjson.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON plan per line"))
        .collect();
    assert_eq!(&lines, plans);
}
