#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use freelens_agent_install::{
    ActionKind, AgentKind, InstallError, InstallRequest, ReportOperation, ReportStatus, install,
    status, uninstall,
};
use serde_json::Value;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    bin: PathBuf,
    home: PathBuf,
    mock_state: PathBuf,
    log: PathBuf,
    binary: PathBuf,
    path_env: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().to_path_buf();
        let bin = root.join("bin");
        let mock_state = root.join("mock-state");
        fs::create_dir_all(&bin).expect("bin dir");
        fs::create_dir_all(&mock_state).expect("mock state dir");
        let home = root.join("home");
        let log = root.join("mock.log");
        let binary = root.join("freelens-bin");
        fs::write(&binary, "#!/bin/sh\nexit 0\n").expect("binary placeholder");
        let path_env = format!("{}:/usr/bin:/bin", bin.display());
        Self {
            _temp: temp,
            bin,
            home,
            mock_state,
            log,
            binary,
            path_env,
        }
    }

    fn request(&self, agent: AgentKind) -> InstallRequest {
        InstallRequest {
            agent,
            profile: if agent == AgentKind::Dsh {
                Some("dsh-tui".to_string())
            } else {
                None
            },
            binary_path: self.binary.clone(),
            dry_run: false,
            apply: false,
            force: false,
            home_dir: Some(self.home.clone()),
            path_env: Some(self.path_env.clone()),
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.home.join(".local/share/freelens")
    }

    fn bundle_dir(&self) -> PathBuf {
        self.data_dir().join("dsh/freelens-mcp")
    }

    fn calls(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn count_calls(&self, needle: &str) -> usize {
        self.calls()
            .lines()
            .filter(|line| line.contains(needle))
            .count()
    }

    fn write_mcp_mock(&self, name: &str) {
        let state = self.mock_state.join(format!("{name}_state"));
        let script = format!(
            r#"#!/bin/sh
STATE="{state}"
LOG="{log}"
printf '{name} %s\n' "$*" >> "$LOG"
if [ "$1" = "mcp" ] && [ "$2" = "get" ]; then
  if [ -f "$STATE" ]; then
    printf 'freelens:\n  command: '
    cat "$STATE"
    printf '\n  args: mcp\n'
    exit 0
  fi
  printf 'No MCP server found with name freelens\n' >&2
  exit 1
fi
if [ "$1" = "mcp" ] && [ "$2" = "add" ]; then
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--" ]; then printf '%s' "$arg" > "$STATE"; fi
    prev="$arg"
  done
  exit 0
fi
if [ "$1" = "mcp" ] && [ "$2" = "remove" ]; then
  rm -f "$STATE"
  exit 0
fi
printf 'unexpected args: %s\n' "$*" >&2
exit 2
"#,
            state = state.display(),
            log = self.log.display()
        );
        write_script(&self.bin.join(name), &script);
    }

    fn write_dsh_mock(&self) {
        let state = self.mock_state.join("dsh_bundle");
        let script = format!(
            r#"#!/bin/sh
STATE="{state}"
LOG="{log}"
printf 'dsh %s\n' "$*" >> "$LOG"
if [ "$1" = "plugin" ]; then
  action=""
  bundle=""
  while [ $# -gt 0 ]; do
    case "$1" in
      add)
        action="add"
        shift
        bundle="$1"
        ;;
      remove)
        action="remove"
        shift
        ;;
    esac
    shift
  done
  if [ "$action" = "add" ]; then
    printf '%s' "$bundle" > "$STATE"
    exit 0
  fi
  if [ "$action" = "remove" ]; then
    rm -f "$STATE"
    exit 0
  fi
  exit 2
fi
if [ -f "$STATE" ]; then
  bundle="$(cat "$STATE")"
  if [ -f "$bundle/cordis.patch.yml" ]; then
    printf -- '- id: freelens-mcp\n  name: "@deepseek-ai/dsh-mcp-client"\n'
    grep 'command:' "$bundle/cordis.patch.yml"
    exit 0
  fi
fi
printf '[]\n'
exit 0
"#,
            state = state.display(),
            log = self.log.display()
        );
        write_script(&self.bin.join("dsh"), &script);
    }
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, body).expect("write mock script");
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("chmod mock script");
}

fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read json file");
    serde_json::from_str(&text).expect("parse json")
}

#[test]
fn agent_kind_parses_displays_and_serializes_lowercase() {
    assert_eq!(
        "claude".parse::<AgentKind>().expect("claude"),
        AgentKind::Claude
    );
    assert_eq!(
        "CODEX".parse::<AgentKind>().expect("codex"),
        AgentKind::Codex
    );
    assert_eq!("dsh".parse::<AgentKind>().expect("dsh"), AgentKind::Dsh);
    assert!(matches!(
        "k9s".parse::<AgentKind>(),
        Err(InstallError::UnknownAgent(_))
    ));
    assert_eq!(AgentKind::Claude.to_string(), "claude");
    assert_eq!(AgentKind::Codex.to_string(), "codex");
    assert_eq!(AgentKind::Dsh.to_string(), "dsh");
    assert_eq!(
        serde_json::to_string(&AgentKind::Dsh).expect("serialize"),
        "\"dsh\""
    );
    assert_eq!(
        serde_json::from_str::<AgentKind>("\"claude\"").expect("deserialize"),
        AgentKind::Claude
    );
}

#[test]
fn claude_dry_run_plans_without_touching_disk() {
    let fx = Fixture::new();
    fx.write_mcp_mock("claude");
    let req = fx.request(AgentKind::Claude);
    let report = install(&req).expect("dry-run install");
    assert_eq!(report.operation, ReportOperation::Install);
    assert_eq!(report.status, ReportStatus::Planned);
    assert!(report.dry_run);
    assert!(!report.applied);
    assert!(!report.installed);
    assert!(report.verified.is_none());

    let skill_path = fx.home.join(".claude/skills/freelens/SKILL.md");
    let skill_path_string = skill_path.to_string_lossy().into_owned();
    assert!(
        report
            .plan
            .iter()
            .any(|line| line.starts_with("[create]") && line.contains(&skill_path_string)),
        "plan: {:#?}",
        report.plan
    );
    let expected_cmd = format!(
        "claude mcp add --scope user --transport stdio freelens -- {} mcp",
        fx.binary.display()
    );
    assert!(
        report
            .actions
            .iter()
            .any(|action| action.kind == ActionKind::RunCommand && action.target == expected_cmd),
        "actions: {:?}",
        report.actions
    );
    assert!(fx.calls().contains("claude mcp get freelens"));
    assert!(
        !fx.home.exists(),
        "dry-run must not create files under home"
    );
    assert!(!fx.mock_state.join("claude_state").exists());
    assert_eq!(fx.count_calls("claude mcp add"), 0);

    let mut explicit_dry_run = fx.request(AgentKind::Claude);
    explicit_dry_run.apply = true;
    explicit_dry_run.dry_run = true;
    let report = install(&explicit_dry_run).expect("explicit dry-run");
    assert_eq!(report.status, ReportStatus::Planned);
    assert!(report.dry_run);
    assert!(!report.applied);
    assert!(!fx.home.exists());
    assert_eq!(fx.count_calls("claude mcp add"), 0);
}

#[test]
fn claude_apply_is_idempotent_and_uninstall_removes_owned_entries() {
    let fx = Fixture::new();
    fx.write_mcp_mock("claude");
    let unrelated = fx.home.join(".claude/skills/other/SKILL.md");
    fs::create_dir_all(unrelated.parent().expect("unrelated parent")).expect("unrelated dir");
    fs::write(&unrelated, "keep me").expect("unrelated file");
    let mut req = fx.request(AgentKind::Claude);
    req.apply = true;

    let report = install(&req).expect("apply install");
    assert_eq!(report.operation, ReportOperation::Install);
    assert_eq!(report.status, ReportStatus::Installed);
    assert!(!report.dry_run);
    assert!(report.applied);
    assert!(report.installed);
    assert_eq!(report.verified, Some(true));

    for skill in freelens_skills::SKILLS {
        let path = fx
            .home
            .join(".claude/skills")
            .join(skill.name)
            .join("SKILL.md");
        assert_eq!(fs::read_to_string(path).expect("skill file"), skill.content);
    }
    let manifest_path = fx.home.join(".claude/skills/.freelens-manifest.json");
    let manifest = read_json(&manifest_path);
    assert_eq!(manifest["owners"], serde_json::json!(["claude"]));
    assert!(manifest["skills"]["freelens"]["sha256"].is_string());

    let expected_cmd = format!(
        "claude mcp add --scope user --transport stdio freelens -- {} mcp",
        fx.binary.display()
    );
    assert!(fx.calls().contains(&expected_cmd), "calls:\n{}", fx.calls());
    assert_eq!(
        fs::read_to_string(fx.mock_state.join("claude_state")).expect("mock state"),
        fx.binary.display().to_string()
    );

    let status_report = status(&req).expect("status");
    assert_eq!(status_report.status, ReportStatus::Installed);
    assert!(status_report.installed);
    assert!(status_report.dry_run);
    assert!(!status_report.applied);

    let serialized = serde_json::to_value(&report).expect("serialize report");
    assert_eq!(serialized["agent"], "claude");
    assert_eq!(serialized["operation"], "install");
    assert_eq!(serialized["status"], "installed");
    assert!(serialized["actions"].is_array());
    assert!(serialized["plan"].is_array());

    let second = install(&req).expect("second apply");
    assert_eq!(second.status, ReportStatus::Unchanged);
    assert!(!second.applied);
    assert!(second.installed);
    assert_eq!(second.verified, Some(true));
    assert!(
        second
            .actions
            .iter()
            .all(|action| action.kind == ActionKind::Keep),
        "unexpected actions: {:?}",
        second.actions
    );
    assert_eq!(fx.count_calls("claude mcp add"), 1);

    let mut dry_uninstall = fx.request(AgentKind::Claude);
    dry_uninstall.apply = false;
    let planned = uninstall(&dry_uninstall).expect("dry uninstall");
    assert_eq!(planned.status, ReportStatus::Planned);
    assert!(planned.dry_run);
    assert!(!planned.applied);
    assert!(
        planned
            .plan
            .iter()
            .any(|line| line.contains("claude mcp remove freelens --scope user")),
        "plan: {:#?}",
        planned.plan
    );
    assert!(fx.home.join(".claude/skills/freelens/SKILL.md").exists());
    assert!(fx.mock_state.join("claude_state").exists());
    assert_eq!(fx.count_calls("claude mcp remove"), 0);

    let removed = uninstall(&req).expect("uninstall apply");
    assert_eq!(removed.status, ReportStatus::Uninstalled);
    assert!(removed.applied);
    assert!(!removed.installed);
    assert_eq!(removed.verified, Some(true));
    for skill in freelens_skills::SKILLS {
        let path = fx
            .home
            .join(".claude/skills")
            .join(skill.name)
            .join("SKILL.md");
        assert!(!path.exists(), "{} should be removed", path.display());
    }
    assert!(!manifest_path.exists());
    assert!(!fx.mock_state.join("claude_state").exists());
    assert!(
        fx.calls()
            .contains("claude mcp remove freelens --scope user")
    );
    assert_eq!(
        fs::read_to_string(&unrelated).expect("unrelated file kept"),
        "keep me"
    );
    let backup_files = collect_files(&fx.data_dir().join("backups/claude"));
    assert!(
        backup_files.iter().any(|path| {
            fs::read_to_string(path)
                .map(|text| text.contains("# Freelens Kubernetes Workflow"))
                .unwrap_or(false)
        }),
        "expected a backup of the removed skill files"
    );

    let after = status(&req).expect("status after uninstall");
    assert_eq!(after.status, ReportStatus::NotInstalled);
    assert!(!after.installed);
    let again = uninstall(&req).expect("second uninstall");
    assert_eq!(again.status, ReportStatus::NotInstalled);
    assert!(!again.applied);
    assert_eq!(again.verified, Some(true));
}

#[test]
fn owned_outdated_skill_is_updated_without_force() {
    let fx = Fixture::new();
    fx.write_mcp_mock("claude");
    let mut req = fx.request(AgentKind::Claude);
    req.apply = true;
    install(&req).expect("install");

    let manifest_path = fx.home.join(".claude/skills/.freelens-manifest.json");
    let skill_path = fx.home.join(".claude/skills/freelens/SKILL.md");
    let old_content = "previous owned version";
    let old_sha = freelens_skills::sha256_hex(old_content);
    fs::write(&skill_path, old_content).expect("write old skill");
    let mut manifest = read_json(&manifest_path);
    manifest["skills"]["freelens"]["sha256"] = serde_json::json!(old_sha);
    fs::write(
        &manifest_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&manifest).expect("serialize manifest")
        ),
    )
    .expect("write old manifest hash");

    let dry = install(&fx.request(AgentKind::Claude)).expect("dry update");
    assert_eq!(dry.status, ReportStatus::Planned);
    assert!(
        dry.actions.iter().any(|action| {
            action.kind == ActionKind::UpdateFile && action.target == skill_path.to_string_lossy()
        }),
        "actions: {:?}",
        dry.actions
    );
    assert_eq!(
        fs::read_to_string(&skill_path).expect("still old"),
        old_content
    );

    let updated = install(&req).expect("update without force");
    assert_eq!(updated.status, ReportStatus::Installed);
    assert!(updated.conflicts.is_empty());
    let canonical = freelens_skills::find("freelens").expect("canonical skill");
    assert_eq!(
        fs::read_to_string(&skill_path).expect("canonical content"),
        canonical.content
    );
    let manifest = read_json(&manifest_path);
    assert_eq!(
        manifest["skills"]["freelens"]["sha256"],
        freelens_skills::sha256_hex(canonical.content)
    );
}

#[test]
fn codex_install_uses_agents_skills_and_codex_cli() {
    let fx = Fixture::new();
    fx.write_mcp_mock("codex");
    let mut req = fx.request(AgentKind::Codex);
    req.apply = true;

    let report = install(&req).expect("codex install");
    assert_eq!(report.status, ReportStatus::Installed);
    assert_eq!(report.verified, Some(true));
    assert!(fx.home.join(".agents/skills/freelens/SKILL.md").exists());
    assert!(
        fx.home
            .join(".agents/skills/freelens-diagnose/SKILL.md")
            .exists()
    );
    let manifest = read_json(&fx.home.join(".agents/skills/.freelens-manifest.json"));
    assert_eq!(manifest["owners"], serde_json::json!(["codex"]));
    let expected = format!("codex mcp add freelens -- {} mcp", fx.binary.display());
    assert!(fx.calls().contains(&expected), "calls:\n{}", fx.calls());
    assert!(!fx.home.join(".claude").exists());

    let again = install(&req).expect("second codex install");
    assert_eq!(again.status, ReportStatus::Unchanged);
    assert_eq!(fx.count_calls("codex mcp add"), 1);

    let status_report = status(&req).expect("codex status");
    assert_eq!(status_report.status, ReportStatus::Installed);
    assert!(status_report.installed);

    let removed = uninstall(&req).expect("codex uninstall");
    assert_eq!(removed.status, ReportStatus::Uninstalled);
    assert!(!fx.home.join(".agents/skills/freelens/SKILL.md").exists());
    assert!(!fx.mock_state.join("codex_state").exists());
    assert_eq!(fx.count_calls("codex mcp remove freelens"), 1);
}

#[test]
fn missing_cli_is_warning_in_dry_run_and_error_on_apply() {
    let fx = Fixture::new();
    let mut req = fx.request(AgentKind::Codex);
    req.path_env = Some(fx.bin.display().to_string());

    let report = install(&req).expect("dry-run without cli");
    assert_eq!(report.status, ReportStatus::Planned);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("codex") && warning.contains("not found")),
        "warnings: {:?}",
        report.warnings
    );
    assert!(
        report
            .plan
            .iter()
            .any(|line| line.contains("codex mcp add freelens --"))
    );
    assert!(!fx.home.exists());

    req.apply = true;
    let error = install(&req).expect_err("apply without cli must fail");
    assert!(
        matches!(error, InstallError::CliNotFound { cli: "codex", .. }),
        "unexpected error: {error}"
    );
    assert!(
        !fx.home.exists(),
        "failed apply must not leave partial files"
    );
}

#[test]
fn conflict_requires_force_and_backs_up_replaced_file() {
    let fx = Fixture::new();
    fx.write_mcp_mock("claude");
    let skill_path = fx.home.join(".claude/skills/freelens/SKILL.md");
    fs::create_dir_all(skill_path.parent().expect("skill parent")).expect("skill dir");
    fs::write(&skill_path, "user-owned skill content").expect("pre-existing skill");

    let mut req = fx.request(AgentKind::Claude);
    let dry = install(&req).expect("dry conflict");
    assert_eq!(dry.status, ReportStatus::Conflict);
    assert!(!dry.conflicts.is_empty());
    assert!(
        dry.actions
            .iter()
            .any(|action| action.kind == ActionKind::Conflict)
    );
    assert_eq!(
        fs::read_to_string(&skill_path).expect("unchanged"),
        "user-owned skill content"
    );
    assert!(
        !fx.home
            .join(".claude/skills/freelens-diagnose/SKILL.md")
            .exists()
    );
    assert!(!fx.mock_state.join("claude_state").exists());

    req.apply = true;
    let error = install(&req).expect_err("apply conflict");
    assert!(
        matches!(error, InstallError::Conflict { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read_to_string(&skill_path).expect("still unchanged"),
        "user-owned skill content"
    );
    assert!(!fx.mock_state.join("claude_state").exists());
    assert_eq!(fx.count_calls("claude mcp add"), 0);

    req.force = true;
    let report = install(&req).expect("forced apply");
    assert_eq!(report.status, ReportStatus::Installed);
    assert!(
        report
            .actions
            .iter()
            .any(|action| action.kind == ActionKind::BackupFile)
    );
    assert!(
        fs::read_to_string(&skill_path)
            .expect("canonical")
            .starts_with("---\nname: freelens\n")
    );
    let backups = collect_files(&fx.data_dir().join("backups/claude"));
    assert!(
        backups.iter().any(|path| {
            fs::read_to_string(path)
                .map(|text| text == "user-owned skill content")
                .unwrap_or(false)
        }),
        "backup of replaced file expected"
    );
}

#[test]
fn modified_owned_skill_conflicts_status_and_uninstall_until_forced() {
    let fx = Fixture::new();
    fx.write_mcp_mock("claude");
    let mut req = fx.request(AgentKind::Claude);
    req.apply = true;
    install(&req).expect("install");
    let skill_path = fx.home.join(".claude/skills/freelens-diagnose/SKILL.md");
    let original = fs::read_to_string(&skill_path).expect("original skill");
    fs::write(&skill_path, original.replace("Troubleshoot", "Modified")).expect("modify skill");

    let status_report = status(&req).expect("status conflict");
    assert_eq!(status_report.status, ReportStatus::Conflict);
    assert!(!status_report.installed);
    let error = install(&req).expect_err("reinstall conflict");
    assert!(matches!(error, InstallError::Conflict { .. }));
    let error = uninstall(&req).expect_err("uninstall conflict");
    assert!(matches!(error, InstallError::Conflict { .. }));
    assert!(skill_path.exists());

    req.force = true;
    let reinstalled = install(&req).expect("forced reinstall");
    assert_eq!(reinstalled.status, ReportStatus::Installed);
    assert!(
        fs::read_to_string(&skill_path)
            .expect("restored")
            .contains("Troubleshoot")
    );

    fs::write(&skill_path, "locally edited").expect("modify again");
    let removed = uninstall(&req).expect("forced uninstall");
    assert_eq!(removed.status, ReportStatus::Uninstalled);
    assert!(!skill_path.exists());
}

#[test]
fn dsh_install_generates_bundle_and_registers_profile() {
    let fx = Fixture::new();
    fx.write_dsh_mock();
    let mut req = fx.request(AgentKind::Dsh);
    req.apply = true;

    let report = install(&req).expect("dsh install");
    assert_eq!(report.operation, ReportOperation::Install);
    assert_eq!(report.status, ReportStatus::Installed);
    assert_eq!(report.profile.as_deref(), Some("dsh-tui"));
    assert_eq!(report.verified, Some(true));

    let bundle = fx.bundle_dir();
    let package = read_json(&bundle.join("package.json"));
    assert_eq!(package["name"], "@local/freelens-mcp");
    assert_eq!(package["dsh"]["bundle"]["patch"], "./cordis.patch.yml");
    assert_eq!(package["engines"]["dsh"], ">=0.3.0-0 <0.4.0-0");
    let patch = fs::read_to_string(bundle.join("cordis.patch.yml")).expect("patch");
    for needle in [
        "@deepseek-ai/dsh-mcp-client",
        "id: freelens-mcp",
        "serverName: freelens",
        "transport: stdio",
        "toolLoading: on-demand",
        "toolCallTimeoutMs: 120000",
        "KUBECONFIG: !!js process.env.KUBECONFIG",
        "- mcp",
    ] {
        assert!(patch.contains(needle), "cordis.patch.yml missing {needle}");
    }
    assert!(patch.contains(&fx.binary.display().to_string()));
    let parsed: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&patch).expect("cordis.patch.yml parses as YAML");
    assert!(parsed.is_sequence());
    let manifest_path = fx.data_dir().join("dsh/.freelens-manifest.json");
    assert!(manifest_path.exists());
    assert!(fx.home.join(".agents/skills/freelens/SKILL.md").exists());
    assert_eq!(
        fs::read_to_string(fx.mock_state.join("dsh_bundle")).expect("dsh state"),
        bundle.display().to_string()
    );
    let expected_add = format!("dsh plugin --profile dsh-tui add {}", bundle.display());
    assert!(fx.calls().contains(&expected_add), "calls:\n{}", fx.calls());

    let status_report = status(&req).expect("dsh status");
    assert_eq!(status_report.status, ReportStatus::Installed);
    assert!(status_report.installed);
    assert!(status_report.dry_run);

    let plugin_calls_before = fx.count_calls("dsh plugin");
    let again = install(&req).expect("second dsh install");
    assert_eq!(again.status, ReportStatus::Unchanged);
    assert!(!again.applied);
    assert_eq!(again.verified, Some(true));
    assert_eq!(
        fx.count_calls("dsh plugin"),
        plugin_calls_before,
        "idempotent install must not call plugin add again"
    );

    let mut dry_remove = fx.request(AgentKind::Dsh);
    dry_remove.apply = false;
    let planned = uninstall(&dry_remove).expect("dsh dry uninstall");
    assert_eq!(planned.status, ReportStatus::Planned);
    assert!(
        planned.plan.iter().any(|line| {
            line.contains("dsh plugin --profile dsh-tui remove @local/freelens-mcp")
        }),
        "plan: {:#?}",
        planned.plan
    );
    assert!(bundle.join("package.json").exists());
    assert!(fx.mock_state.join("dsh_bundle").exists());
    assert_eq!(fx.count_calls("dsh plugin --profile dsh-tui remove"), 0);

    let removed = uninstall(&req).expect("dsh uninstall");
    assert_eq!(removed.status, ReportStatus::Uninstalled);
    assert_eq!(removed.verified, Some(true));
    assert!(!bundle.exists(), "bundle directory should be removed");
    assert!(!manifest_path.exists());
    assert!(!fx.home.join(".agents/skills/freelens/SKILL.md").exists());
    assert!(!fx.mock_state.join("dsh_bundle").exists());
    assert_eq!(
        fx.count_calls("dsh plugin --profile dsh-tui remove @local/freelens-mcp"),
        1
    );

    let after = status(&req).expect("dsh status after uninstall");
    assert_eq!(after.status, ReportStatus::NotInstalled);
    let again_remove = uninstall(&req).expect("second dsh uninstall");
    assert_eq!(again_remove.status, ReportStatus::NotInstalled);
    assert!(!again_remove.applied);
}

#[test]
fn dsh_bundle_conflict_requires_force() {
    let fx = Fixture::new();
    fx.write_dsh_mock();
    let bundle = fx.bundle_dir();
    fs::create_dir_all(&bundle).expect("bundle dir");
    let patch = bundle.join("cordis.patch.yml");
    fs::write(&patch, "user file").expect("pre-existing patch");

    let mut req = fx.request(AgentKind::Dsh);
    let dry = install(&req).expect("dry conflict");
    assert_eq!(dry.status, ReportStatus::Conflict);
    assert!(!dry.conflicts.is_empty());

    req.apply = true;
    let error = install(&req).expect_err("apply conflict");
    assert!(matches!(error, InstallError::Conflict { .. }));
    assert_eq!(fs::read_to_string(&patch).expect("unchanged"), "user file");
    assert!(!bundle.join("package.json").exists());
    assert!(!fx.mock_state.join("dsh_bundle").exists());

    req.force = true;
    let report = install(&req).expect("forced install");
    assert_eq!(report.status, ReportStatus::Installed);
    assert!(
        fs::read_to_string(&patch)
            .expect("canonical patch")
            .contains("freelens-mcp")
    );
    let backups = collect_files(&fx.data_dir().join("backups/dsh"));
    assert!(
        backups.iter().any(|path| {
            fs::read_to_string(path)
                .map(|text| text == "user file")
                .unwrap_or(false)
        }),
        "backup of replaced bundle file expected"
    );
}

#[test]
fn shared_agents_skills_tracks_owners_for_codex_and_dsh() {
    let fx = Fixture::new();
    fx.write_mcp_mock("codex");
    fx.write_dsh_mock();
    let mut codex = fx.request(AgentKind::Codex);
    codex.apply = true;
    install(&codex).expect("codex install");
    let mut dsh = fx.request(AgentKind::Dsh);
    dsh.apply = true;
    install(&dsh).expect("dsh install");

    let manifest_path = fx.home.join(".agents/skills/.freelens-manifest.json");
    let manifest = read_json(&manifest_path);
    assert_eq!(manifest["owners"], serde_json::json!(["codex", "dsh"]));

    uninstall(&codex).expect("codex uninstall");
    assert!(
        fx.home.join(".agents/skills/freelens/SKILL.md").exists(),
        "shared skills must stay for DSH"
    );
    let manifest = read_json(&manifest_path);
    assert_eq!(manifest["owners"], serde_json::json!(["dsh"]));
    assert!(!fx.mock_state.join("codex_state").exists());
    assert!(fx.mock_state.join("dsh_bundle").exists());

    uninstall(&dsh).expect("dsh uninstall");
    assert!(!fx.home.join(".agents/skills/freelens/SKILL.md").exists());
    assert!(!manifest_path.exists());
}

#[test]
fn dsh_profile_is_validated() {
    let fx = Fixture::new();
    let mut req = fx.request(AgentKind::Dsh);
    req.profile = Some("bad profile".to_string());
    let error = install(&req).expect_err("invalid profile");
    assert!(
        matches!(error, InstallError::InvalidProfile(_)),
        "unexpected error: {error}"
    );
    if std::env::var_os("DSH_PROFILE").is_none() {
        let mut missing = fx.request(AgentKind::Dsh);
        missing.profile = None;
        let error = install(&missing).expect_err("missing profile");
        assert!(
            matches!(error, InstallError::MissingProfile),
            "unexpected error: {error}"
        );
    }
    assert!(!fx.home.exists());
}
