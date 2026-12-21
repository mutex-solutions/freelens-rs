//! Planning context, action builder, execution, and reporting helpers.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::runner::{self, Verification};
use crate::{
    Action, ActionKind, AgentKind, InstallError, InstallReport, InstallRequest, ReportOperation,
    ReportStatus, dsh,
};

/// Result of reading a JSON manifest file.
pub(crate) enum Loaded<T> {
    Missing,
    Valid(T),
    Invalid(String),
}

/// A conflict discovered while planning.
#[derive(Debug, Clone)]
pub(crate) struct ConflictRecord {
    pub target: String,
    pub reason: String,
}

/// Component status collected for a `status` report.
#[derive(Debug, Default)]
pub(crate) struct StatusPart {
    pub present_any: bool,
    pub all_ok: bool,
    pub lines: Vec<String>,
    pub conflicts: Vec<ConflictRecord>,
}

/// Resolved configuration shared by all planning and execution steps.
pub(crate) struct Ctx<'a> {
    pub req: &'a InstallRequest,
    pub agent: AgentKind,
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub binary_display: String,
    pub profile: Option<String>,
    pub apply: bool,
    pub dry_run: bool,
    pub force: bool,
    pub backup_stamp: String,
}

impl<'a> Ctx<'a> {
    pub(crate) fn new(
        req: &'a InstallRequest,
        operation: ReportOperation,
    ) -> Result<Self, InstallError> {
        if req.binary_path.as_os_str().is_empty() {
            return Err(InstallError::InvalidBinaryPath(
                "binary path is empty".to_string(),
            ));
        }
        let binary = absolute_path(&req.binary_path)?;
        if binary.as_os_str().is_empty() {
            return Err(InstallError::InvalidBinaryPath(
                "binary path is empty".to_string(),
            ));
        }
        let binary_display = binary.to_string_lossy().into_owned();
        let home = match &req.home_dir {
            Some(home) => absolute_path(home)?,
            None => dirs::home_dir().ok_or(InstallError::HomeNotFound)?,
        };
        let data_dir = app_data_dir(req, &home)?;
        let apply = matches!(
            operation,
            ReportOperation::Install | ReportOperation::Uninstall
        ) && req.apply
            && !req.dry_run;
        let profile = if req.agent == AgentKind::Dsh {
            Some(dsh::resolve_profile(req)?)
        } else {
            None
        };
        Ok(Self {
            req,
            agent: req.agent,
            home,
            data_dir,
            binary_display,
            profile,
            apply,
            dry_run: !apply,
            force: req.force,
            backup_stamp: backup_stamp(),
        })
    }
}

fn backup_stamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    format!("{millis}-{}", std::process::id())
}

/// Resolve a path against the current directory without requiring it to exist.
pub(crate) fn absolute_path(path: &Path) -> Result<PathBuf, InstallError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|source| InstallError::Io {
            path: PathBuf::from("."),
            source,
        })?;
        Ok(cwd.join(path))
    }
}

/// Resolve the Freelens application data directory.
///
/// When `home_dir` is overridden (tests/portable installs) ambient
/// `XDG_DATA_HOME` is ignored so the override stays hermetic. Otherwise
/// `$XDG_DATA_HOME/freelens` is used, falling back to
/// `<home>/.local/share/freelens`.
fn app_data_dir(req: &InstallRequest, home: &Path) -> Result<PathBuf, InstallError> {
    if req.home_dir.is_some() {
        return absolute_path(&home.join(".local").join("share").join("freelens"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        let base = absolute_path(Path::new(&xdg))?;
        return Ok(base.join("freelens"));
    }
    absolute_path(&home.join(".local").join("share").join("freelens"))
}

/// One executable step derived from the plan.
pub(crate) enum Step {
    Backup {
        src: PathBuf,
        dest: PathBuf,
    },
    Write {
        path: PathBuf,
        content: Vec<u8>,
    },
    RemoveFile {
        path: PathBuf,
        remove_parent_if_empty: bool,
    },
    RemoveDir {
        path: PathBuf,
    },
    RunCli {
        cli: &'static str,
        args: Vec<OsString>,
        display: String,
    },
}

/// Collects actions, plan lines, warnings, conflicts, and executable steps.
pub(crate) struct PlanBuilder {
    pub actions: Vec<Action>,
    pub plan: Vec<String>,
    pub warnings: Vec<String>,
    pub conflicts: Vec<ConflictRecord>,
    pub steps: Vec<Step>,
}

impl PlanBuilder {
    pub(crate) fn new() -> Self {
        Self {
            actions: Vec::new(),
            plan: Vec::new(),
            warnings: Vec::new(),
            conflicts: Vec::new(),
            steps: Vec::new(),
        }
    }

    pub(crate) fn status_line(&mut self, line: impl Into<String>) {
        self.plan.push(line.into());
    }

    pub(crate) fn warn(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }

    pub(crate) fn keep(&mut self, target: &str, detail: &str) {
        self.actions.push(Action {
            kind: ActionKind::Keep,
            target: target.to_string(),
            detail: Some(detail.to_string()),
        });
        self.plan.push(format!("[keep] {target}: {detail}"));
    }

    pub(crate) fn conflict(&mut self, target: &str, reason: impl Into<String>) {
        let reason = reason.into();
        self.conflicts.push(ConflictRecord {
            target: target.to_string(),
            reason: reason.clone(),
        });
        self.actions.push(Action {
            kind: ActionKind::Conflict,
            target: target.to_string(),
            detail: Some(reason.clone()),
        });
        self.plan.push(format!(
            "[conflict] {target}: {reason} (use --force to replace)"
        ));
    }

    fn backup_existing(&mut self, ctx: &Ctx<'_>, path: &Path) -> Option<PathBuf> {
        if fs::symlink_metadata(path).is_err() {
            return None;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let path_key = freelens_skills::sha256_hex(path.to_string_lossy().as_bytes());
        let short: String = path_key.chars().take(12).collect();
        let dir = ctx
            .data_dir
            .join("backups")
            .join(ctx.agent.as_str())
            .join(&ctx.backup_stamp);
        let dest = dir.join(format!("{short}-{file_name}"));
        if self
            .steps
            .iter()
            .any(|step| matches!(step, Step::Backup { dest: existing, .. } if existing == &dest))
        {
            return Some(dest);
        }
        let src_display = path.to_string_lossy().into_owned();
        let dest_display = dest.to_string_lossy().into_owned();
        self.actions.push(Action {
            kind: ActionKind::BackupFile,
            target: src_display.clone(),
            detail: Some(format!("backup -> {dest_display}")),
        });
        self.plan
            .push(format!("[backup] {src_display} -> {dest_display}"));
        self.steps.push(Step::Backup {
            src: path.to_path_buf(),
            dest: dest.clone(),
        });
        Some(dest)
    }

    pub(crate) fn create_file(&mut self, path: &Path, content: Vec<u8>, sha256: &str) {
        let target = path.to_string_lossy().into_owned();
        self.actions.push(Action {
            kind: ActionKind::CreateFile,
            target: target.clone(),
            detail: Some(format!("sha256:{sha256}")),
        });
        self.plan
            .push(format!("[create] {target} (sha256 {sha256})"));
        self.steps.push(Step::Write {
            path: path.to_path_buf(),
            content,
        });
    }

    pub(crate) fn update_file(
        &mut self,
        ctx: &Ctx<'_>,
        path: &Path,
        content: Vec<u8>,
        sha256: &str,
    ) {
        self.backup_existing(ctx, path);
        let target = path.to_string_lossy().into_owned();
        self.actions.push(Action {
            kind: ActionKind::UpdateFile,
            target: target.clone(),
            detail: Some(format!("sha256:{sha256}")),
        });
        self.plan
            .push(format!("[update] {target} (sha256 {sha256})"));
        self.steps.push(Step::Write {
            path: path.to_path_buf(),
            content,
        });
    }

    pub(crate) fn remove_file(&mut self, ctx: &Ctx<'_>, path: &Path, remove_parent_if_empty: bool) {
        if fs::symlink_metadata(path).is_err() {
            return;
        }
        self.backup_existing(ctx, path);
        let target = path.to_string_lossy().into_owned();
        self.actions.push(Action {
            kind: ActionKind::RemoveFile,
            target: target.clone(),
            detail: None,
        });
        self.plan.push(format!("[remove] {target}"));
        self.steps.push(Step::RemoveFile {
            path: path.to_path_buf(),
            remove_parent_if_empty,
        });
    }

    pub(crate) fn remove_empty_dir(&mut self, path: &Path) {
        if !path.is_dir() {
            return;
        }
        let target = path.to_string_lossy().into_owned();
        self.actions.push(Action {
            kind: ActionKind::RemoveDir,
            target: target.clone(),
            detail: None,
        });
        self.plan.push(format!("[remove-dir] {target}"));
        self.steps.push(Step::RemoveDir {
            path: path.to_path_buf(),
        });
    }

    pub(crate) fn run_cli(&mut self, cli: &'static str, args: Vec<String>) {
        let display = runner::format_command(cli, &args);
        self.actions.push(Action {
            kind: ActionKind::RunCommand,
            target: display.clone(),
            detail: None,
        });
        self.plan.push(format!("[run] {display}"));
        self.steps.push(Step::RunCli {
            cli,
            args: args.into_iter().map(OsString::from).collect(),
            display,
        });
    }
}

impl Default for PlanBuilder {
    fn default() -> Self {
        Self::new()
    }
}

fn execute_steps(ctx: &Ctx<'_>, steps: &[Step]) -> Result<(), InstallError> {
    for step in steps {
        match step {
            Step::Backup { src, dest } => {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|source| InstallError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
                fs::copy(src, dest).map_err(|source| InstallError::Io {
                    path: dest.clone(),
                    source,
                })?;
            }
            Step::Write { path, content } => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|source| InstallError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
                fs::write(path, content).map_err(|source| InstallError::Io {
                    path: path.clone(),
                    source,
                })?;
            }
            Step::RemoveFile {
                path,
                remove_parent_if_empty,
            } => {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(source) => {
                        return Err(InstallError::Io {
                            path: path.clone(),
                            source,
                        });
                    }
                }
                if *remove_parent_if_empty && let Some(parent) = path.parent() {
                    let _ = fs::remove_dir(parent);
                }
            }
            Step::RemoveDir { path } => match fs::remove_dir(path) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(source) => {
                    return Err(InstallError::Io {
                        path: path.clone(),
                        source,
                    });
                }
            },
            Step::RunCli { cli, args, display } => {
                let resolved =
                    runner::resolve_cli(ctx, cli).ok_or_else(|| InstallError::CliNotFound {
                        cli,
                        hint: runner::cli_hint(cli),
                    })?;
                let output = runner::run_command(ctx, &resolved, args)?;
                if !output.success {
                    return Err(InstallError::CommandFailed {
                        command: display.clone(),
                        code: output.code.unwrap_or(-1),
                    });
                }
            }
        }
    }
    Ok(())
}

/// Execute or describe a mutation plan and produce the final report.
pub(crate) fn finish_mutation(
    ctx: &Ctx<'_>,
    builder: PlanBuilder,
    operation: ReportOperation,
    verification: Option<&Verification>,
) -> Result<InstallReport, InstallError> {
    let PlanBuilder {
        actions,
        plan,
        warnings,
        conflicts,
        steps,
    } = builder;

    if ctx.apply
        && let Some(first) = conflicts.first()
    {
        return Err(InstallError::Conflict {
            target: first.target.clone(),
            reason: first.reason.clone(),
        });
    }

    let conflicts_public: Vec<String> = conflicts
        .iter()
        .map(|conflict| format!("{}: {}", conflict.target, conflict.reason))
        .collect();

    let mut report = InstallReport {
        agent: ctx.agent,
        operation,
        profile: ctx.profile.clone(),
        status: ReportStatus::Unchanged,
        installed: false,
        dry_run: ctx.dry_run,
        applied: false,
        actions,
        plan,
        warnings,
        conflicts: conflicts_public,
        verified: None,
    };

    if ctx.apply {
        let mut mutated = false;
        if !steps.is_empty() {
            execute_steps(ctx, &steps)?;
            mutated = true;
        }
        report.applied = mutated;
        if let Some(verify) = verification {
            let ok = runner::verify(ctx, verify)?;
            if !ok {
                return Err(InstallError::VerificationFailed {
                    operation: operation_name(operation),
                    detail: verify.failure_detail(),
                });
            }
            report.verified = Some(true);
        }
        if mutated {
            report.status = match operation {
                ReportOperation::Install => ReportStatus::Installed,
                ReportOperation::Uninstall => ReportStatus::Uninstalled,
                ReportOperation::Status => ReportStatus::Unchanged,
            };
            report.installed = operation == ReportOperation::Install;
        } else {
            report.status = match operation {
                ReportOperation::Install => ReportStatus::Unchanged,
                ReportOperation::Uninstall => ReportStatus::NotInstalled,
                ReportOperation::Status => ReportStatus::Unchanged,
            };
            report.installed = operation == ReportOperation::Install;
        }
    } else if !report.conflicts.is_empty() {
        report.status = ReportStatus::Conflict;
        report.installed = false;
    } else if steps.is_empty() {
        report.status = match operation {
            ReportOperation::Install => ReportStatus::Unchanged,
            ReportOperation::Uninstall => ReportStatus::NotInstalled,
            ReportOperation::Status => ReportStatus::Unchanged,
        };
        report.installed = operation == ReportOperation::Install;
    } else {
        report.status = ReportStatus::Planned;
        report.installed = false;
    }

    Ok(report)
}

fn operation_name(operation: ReportOperation) -> &'static str {
    match operation {
        ReportOperation::Install => "install",
        ReportOperation::Uninstall => "uninstall",
        ReportOperation::Status => "status",
    }
}

/// Build a read-only status report from collected component information.
pub(crate) fn finish_status(
    ctx: &Ctx<'_>,
    builder: PlanBuilder,
    status: ReportStatus,
    installed: bool,
) -> InstallReport {
    let PlanBuilder {
        actions,
        plan,
        warnings,
        conflicts,
        ..
    } = builder;
    InstallReport {
        agent: ctx.agent,
        operation: ReportOperation::Status,
        profile: ctx.profile.clone(),
        status,
        installed,
        dry_run: true,
        applied: false,
        actions,
        plan,
        warnings,
        conflicts: conflicts
            .iter()
            .map(|conflict| format!("{}: {}", conflict.target, conflict.reason))
            .collect(),
        verified: None,
    }
}
