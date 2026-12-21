//! Claude Code and Codex CLI registration via their official `mcp` commands.

use crate::plan::{Ctx, PlanBuilder, StatusPart, finish_mutation, finish_status};
use crate::runner::{self, Verification};
use crate::skills;
use crate::{AgentKind, InstallError, InstallReport, ReportOperation, ReportStatus};

pub(crate) struct McpSpec {
    pub cli: &'static str,
    pub get_args: Vec<String>,
    pub add_args: Vec<String>,
    pub remove_args: Vec<String>,
}

impl McpSpec {
    pub(crate) fn for_agent(agent: AgentKind, binary: &str) -> Option<Self> {
        match agent {
            AgentKind::Claude => Some(Self {
                cli: "claude",
                get_args: vec!["mcp".into(), "get".into(), "freelens".into()],
                add_args: vec![
                    "mcp".into(),
                    "add".into(),
                    "--scope".into(),
                    "user".into(),
                    "--transport".into(),
                    "stdio".into(),
                    "freelens".into(),
                    "--".into(),
                    binary.into(),
                    "mcp".into(),
                ],
                remove_args: vec![
                    "mcp".into(),
                    "remove".into(),
                    "freelens".into(),
                    "--scope".into(),
                    "user".into(),
                ],
            }),
            AgentKind::Codex => Some(Self {
                cli: "codex",
                get_args: vec!["mcp".into(), "get".into(), "freelens".into()],
                add_args: vec![
                    "mcp".into(),
                    "add".into(),
                    "freelens".into(),
                    "--".into(),
                    binary.into(),
                    "mcp".into(),
                ],
                remove_args: vec!["mcp".into(), "remove".into(), "freelens".into()],
            }),
            AgentKind::Dsh => None,
        }
    }
}

fn append_status_part(builder: &mut PlanBuilder, part: StatusPart) {
    for line in part.lines {
        builder.status_line(line);
    }
    for conflict in part.conflicts {
        builder.conflict(&conflict.target, conflict.reason);
    }
}

pub(crate) fn install(ctx: &Ctx<'_>, spec: &McpSpec) -> Result<InstallReport, InstallError> {
    let mut builder = PlanBuilder::new();
    let root = skills::skills_root(ctx.agent, &ctx.home);
    skills::plan_install(ctx, &mut builder, &root)?;
    let verification = plan_mcp_install(ctx, &mut builder, spec)?;
    finish_mutation(
        ctx,
        builder,
        ReportOperation::Install,
        verification.as_ref(),
    )
}

fn plan_mcp_install(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    spec: &McpSpec,
) -> Result<Option<Verification>, InstallError> {
    if runner::resolve_cli(ctx, spec.cli).is_none() {
        if ctx.apply {
            return Err(InstallError::CliNotFound {
                cli: spec.cli,
                hint: runner::cli_hint(spec.cli),
            });
        }
        builder.warn(format!(
            "`{}` CLI not found on PATH; the registration command is planned but `--apply` will fail until it is installed",
            spec.cli
        ));
        builder.run_cli(spec.cli, spec.add_args.clone());
        return Ok(None);
    }

    let probe = runner::run_probe(ctx, spec.cli, &spec.get_args)?.ok_or_else(|| {
        InstallError::CliNotFound {
            cli: spec.cli,
            hint: runner::cli_hint(spec.cli),
        }
    })?;
    if probe.success {
        let matches = probe.stdout.contains(&ctx.binary_display) && probe.stdout.contains("mcp");
        if matches {
            builder.keep(
                "mcp",
                &format!("`{}` MCP server `freelens` is already registered", spec.cli),
            );
        } else if ctx.force {
            builder.run_cli(spec.cli, spec.remove_args.clone());
            builder.run_cli(spec.cli, spec.add_args.clone());
        } else {
            builder.conflict(
                "mcp registration `freelens`",
                format!(
                    "`{}` has a `freelens` MCP server with a different command; use --force to replace it",
                    spec.cli
                ),
            );
        }
    } else {
        builder.run_cli(spec.cli, spec.add_args.clone());
    }

    Ok(Some(Verification::McpGet {
        cli: spec.cli,
        get_args: spec.get_args.clone(),
        expect_present: true,
        binary: ctx.binary_display.clone(),
    }))
}

pub(crate) fn uninstall(ctx: &Ctx<'_>, spec: &McpSpec) -> Result<InstallReport, InstallError> {
    let mut builder = PlanBuilder::new();
    let verification = plan_mcp_uninstall(ctx, &mut builder, spec)?;
    let root = skills::skills_root(ctx.agent, &ctx.home);
    skills::plan_uninstall(ctx, &mut builder, &root)?;
    finish_mutation(
        ctx,
        builder,
        ReportOperation::Uninstall,
        verification.as_ref(),
    )
}

fn plan_mcp_uninstall(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    spec: &McpSpec,
) -> Result<Option<Verification>, InstallError> {
    if runner::resolve_cli(ctx, spec.cli).is_none() {
        if ctx.apply {
            return Err(InstallError::CliNotFound {
                cli: spec.cli,
                hint: runner::cli_hint(spec.cli),
            });
        }
        builder.warn(format!(
            "`{}` CLI not found on PATH; the removal command is planned but `--apply` will fail until it is installed",
            spec.cli
        ));
        builder.run_cli(spec.cli, spec.remove_args.clone());
        return Ok(None);
    }

    let probe = runner::run_probe(ctx, spec.cli, &spec.get_args)?.ok_or_else(|| {
        InstallError::CliNotFound {
            cli: spec.cli,
            hint: runner::cli_hint(spec.cli),
        }
    })?;
    if probe.success {
        builder.run_cli(spec.cli, spec.remove_args.clone());
    } else {
        builder.keep(
            "mcp",
            &format!("`{}` MCP server `freelens` is not registered", spec.cli),
        );
    }

    Ok(Some(Verification::McpGet {
        cli: spec.cli,
        get_args: spec.get_args.clone(),
        expect_present: false,
        binary: ctx.binary_display.clone(),
    }))
}

pub(crate) fn status(ctx: &Ctx<'_>, spec: &McpSpec) -> Result<InstallReport, InstallError> {
    let mut builder = PlanBuilder::new();
    let root = skills::skills_root(ctx.agent, &ctx.home);
    let skills_part = skills::check_status(ctx, &root)?;
    let skills_all_ok = skills_part.all_ok;
    let skills_present_any = skills_part.present_any;
    append_status_part(&mut builder, skills_part);

    let mut mcp_present = false;
    let mut mcp_ok = false;
    let mut mcp_unknown = false;
    if runner::resolve_cli(ctx, spec.cli).is_none() {
        mcp_unknown = true;
        builder.warn(format!(
            "`{}` CLI not found on PATH; cannot check MCP registration",
            spec.cli
        ));
        builder.status_line(format!("mcp: unknown (`{}` CLI not found)", spec.cli));
    } else {
        let probe = runner::run_probe(ctx, spec.cli, &spec.get_args)?.ok_or_else(|| {
            InstallError::CliNotFound {
                cli: spec.cli,
                hint: runner::cli_hint(spec.cli),
            }
        })?;
        if probe.success {
            mcp_present = true;
            let matches =
                probe.stdout.contains(&ctx.binary_display) && probe.stdout.contains("mcp");
            if matches {
                mcp_ok = true;
                builder.status_line(format!(
                    "mcp: registered and matches the Freelens command (`{} mcp get freelens`)",
                    spec.cli
                ));
            } else {
                builder.conflict(
                    "mcp registration `freelens`",
                    format!(
                        "`{}` has a `freelens` MCP server with a different command",
                        spec.cli
                    ),
                );
                builder.status_line(format!(
                    "mcp: registered with a different command (`{} mcp get freelens`)",
                    spec.cli
                ));
            }
        } else {
            builder.status_line(format!(
                "mcp: not registered (`{} mcp get freelens` failed)",
                spec.cli
            ));
        }
    }

    let has_conflicts = !builder.conflicts.is_empty();
    let (status, installed) = if has_conflicts {
        (ReportStatus::Conflict, false)
    } else if mcp_ok && skills_all_ok {
        (ReportStatus::Installed, true)
    } else if mcp_ok || mcp_present || skills_present_any || (mcp_unknown && skills_all_ok) {
        (ReportStatus::Partial, false)
    } else {
        (ReportStatus::NotInstalled, false)
    };
    Ok(finish_status(ctx, builder, status, installed))
}
