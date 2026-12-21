//! CLI resolution, hermetic subprocess execution, and verification.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::InstallError;
use crate::plan::Ctx;

/// Captured result of an agent CLI invocation. Raw output is never placed in
/// reports or errors.
pub(crate) struct CliOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
}

/// Post-apply verification plan.
pub(crate) enum Verification {
    McpGet {
        cli: &'static str,
        get_args: Vec<String>,
        expect_present: bool,
        binary: String,
    },
    DshDump {
        profile: String,
        expect_present: bool,
        binary: String,
    },
}

impl Verification {
    pub(crate) fn failure_detail(&self) -> String {
        match self {
            Self::McpGet {
                cli,
                expect_present,
                ..
            } => {
                if *expect_present {
                    format!("`{cli} mcp get freelens` does not show the expected Freelens command")
                } else {
                    format!("`{cli} mcp get freelens` still reports a registration")
                }
            }
            Self::DshDump {
                profile,
                expect_present,
                ..
            } => {
                if *expect_present {
                    format!(
                        "`dsh --profile {profile} --dump-config` does not contain the Freelens MCP row"
                    )
                } else {
                    format!(
                        "`dsh --profile {profile} --dump-config` still contains the Freelens MCP row"
                    )
                }
            }
        }
    }
}

pub(crate) fn cli_hint(cli: &str) -> String {
    format!("ensure `{cli}` is installed and on PATH before using --apply")
}

/// Resolve an agent CLI using the request's `path_env` override when present.
pub(crate) fn resolve_cli(ctx: &Ctx<'_>, name: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match &ctx.req.path_env {
        Some(path_env) => which::which_in(name, Some(path_env.as_str()), cwd).ok(),
        None => which::which(name).ok(),
    }
}

/// Format a command for plan output with simple shell-safe quoting.
pub(crate) fn format_command(program: &str, args: &[String]) -> String {
    let mut out = String::from(program);
    for arg in args {
        out.push(' ');
        out.push_str(&quote_arg(arg));
    }
    out
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "-_./:@=,+".contains(ch))
    {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

pub(crate) fn to_os_args(args: &[String]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Run a CLI command with captured stdout/stderr. Child environment is only
/// overridden when the request supplies `home_dir`/`path_env`.
pub(crate) fn run_command(
    ctx: &Ctx<'_>,
    program: &Path,
    args: &[OsString],
) -> Result<CliOutput, InstallError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if ctx.req.home_dir.is_some() {
        let home = &ctx.home;
        command.env("HOME", home);
        command.env("XDG_CONFIG_HOME", home.join(".config"));
        command.env("XDG_DATA_HOME", home.join(".local").join("share"));
        command.env("XDG_STATE_HOME", home.join(".local").join("state"));
        command.env("DSH_HOME", home.join(".dsh"));
    }
    if let Some(path_env) = &ctx.req.path_env {
        command.env("PATH", path_env);
    }
    let output = command
        .output()
        .map_err(|source| InstallError::CommandSpawn {
            command: program.to_string_lossy().into_owned(),
            source,
        })?;
    Ok(CliOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
    })
}

/// Run a read-only probe (for example `claude mcp get freelens`). Returns
/// `Ok(None)` when the CLI is not available on PATH.
pub(crate) fn run_probe(
    ctx: &Ctx<'_>,
    cli: &'static str,
    args: &[String],
) -> Result<Option<CliOutput>, InstallError> {
    let Some(program) = resolve_cli(ctx, cli) else {
        return Ok(None);
    };
    run_command(ctx, &program, &to_os_args(args)).map(Some)
}

/// Verify the expected post-apply state via the official CLI.
pub(crate) fn verify(ctx: &Ctx<'_>, verification: &Verification) -> Result<bool, InstallError> {
    match verification {
        Verification::McpGet {
            cli,
            get_args,
            expect_present,
            binary,
        } => {
            let program = resolve_cli(ctx, cli).ok_or_else(|| InstallError::CliNotFound {
                cli,
                hint: cli_hint(cli),
            })?;
            let output = run_command(ctx, &program, &to_os_args(get_args))?;
            if *expect_present {
                Ok(output.success
                    && output.stdout.contains(binary.as_str())
                    && output.stdout.contains("mcp"))
            } else {
                Ok(!output.success)
            }
        }
        Verification::DshDump {
            profile,
            expect_present,
            binary,
        } => {
            let cli = "dsh";
            let program = resolve_cli(ctx, cli).ok_or_else(|| InstallError::CliNotFound {
                cli,
                hint: cli_hint(cli),
            })?;
            let args = vec![
                OsString::from("--profile"),
                OsString::from(profile),
                OsString::from("--dump-config"),
            ];
            let output = run_command(ctx, &program, &args)?;
            let has_marker = output.stdout.contains("freelens-mcp");
            if *expect_present {
                Ok(output.success && has_marker && output.stdout.contains(binary.as_str()))
            } else {
                Ok(output.success && !has_marker)
            }
        }
    }
}
