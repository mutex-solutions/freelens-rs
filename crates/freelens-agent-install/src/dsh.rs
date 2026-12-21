//! DSH (DeepSeek Harness) config-only bundle and profile registration.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::plan::{
    ConflictRecord, Ctx, Loaded, PlanBuilder, StatusPart, finish_mutation, finish_status,
};
use crate::runner::{self, Verification};
use crate::skills;
use crate::{
    AgentKind, InstallError, InstallReport, InstallRequest, ReportOperation, ReportStatus,
};

pub(crate) const DSH_PACKAGE_NAME: &str = "@local/freelens-mcp";
const DSH_PACKAGE_VERSION: &str = "0.1.0";
const DSH_ENGINES_RANGE: &str = ">=0.3.0-0 <0.4.0-0";
const BUNDLE_MANIFEST_SCHEMA: &str = "freelens.dsh-bundle-manifest/v1";
const BUNDLE_MANIFEST_FILE: &str = ".freelens-manifest.json";
const BUNDLE_FILES: [&str; 2] = ["package.json", "cordis.patch.yml"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BundleManifest {
    schema: String,
    package: String,
    files: BTreeMap<String, String>,
}

/// Resolve the DSH profile from the request or `DSH_PROFILE`.
pub(crate) fn resolve_profile(req: &InstallRequest) -> Result<String, InstallError> {
    let profile = match req
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(profile) => profile.to_string(),
        None => std::env::var("DSH_PROFILE")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or(InstallError::MissingProfile)?,
    };
    if profile.len() > 128
        || profile.starts_with('-')
        || !profile
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(InstallError::InvalidProfile(profile));
    }
    Ok(profile)
}

fn bundle_paths(ctx: &Ctx<'_>) -> (PathBuf, PathBuf) {
    let dsh_dir = ctx.data_dir.join("dsh");
    let bundle_dir = dsh_dir.join("freelens-mcp");
    let manifest_path = dsh_dir.join(BUNDLE_MANIFEST_FILE);
    (bundle_dir, manifest_path)
}

fn desired_package_json() -> Result<Vec<u8>, InstallError> {
    let package = serde_json::json!({
        "name": DSH_PACKAGE_NAME,
        "version": DSH_PACKAGE_VERSION,
        "private": true,
        "type": "module",
        "description": "Freelens MCP server bundle for DeepSeek Harness",
        "files": ["cordis.patch.yml"],
        "dsh": { "bundle": { "patch": "./cordis.patch.yml" } },
        "engines": { "dsh": DSH_ENGINES_RANGE }
    });
    let mut text = serde_json::to_string_pretty(&package)
        .map_err(|error| InstallError::Serialization(error.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn desired_cordis_patch(ctx: &Ctx<'_>) -> Result<Vec<u8>, InstallError> {
    let quoted_command = serde_json::to_string(&ctx.binary_display)
        .map_err(|error| InstallError::Serialization(error.to_string()))?;
    let mut content = String::new();
    content.push_str("# Managed by `freelens agent install dsh`; do not edit by hand.\n");
    content.push_str("- insert:\n");
    content.push_str("    - id: freelens-mcp\n");
    content.push_str("      name: '@deepseek-ai/dsh-mcp-client'\n");
    content.push_str("      config:\n");
    content.push_str("        serverName: freelens\n");
    content.push_str("        transport: stdio\n");
    content.push_str(&format!("        command: {quoted_command}\n"));
    content.push_str("        args:\n");
    content.push_str("          - mcp\n");
    content.push_str("        env:\n");
    content.push_str("          KUBECONFIG: !!js process.env.KUBECONFIG\n");
    content.push_str("        toolLoading: on-demand\n");
    content.push_str("        toolCallTimeoutMs: 120000\n");
    content.push_str("        startupTimeoutMs: 30000\n");
    content.push_str("        reconnect:\n");
    content.push_str("          enabled: true\n");
    content.push_str("          maxAttempts: 10\n");
    Ok(content.into_bytes())
}

fn desired_bundle_files(ctx: &Ctx<'_>) -> Result<BTreeMap<String, Vec<u8>>, InstallError> {
    let mut files = BTreeMap::new();
    files.insert("package.json".to_string(), desired_package_json()?);
    files.insert("cordis.patch.yml".to_string(), desired_cordis_patch(ctx)?);
    Ok(files)
}

fn desired_bundle_manifest(files: &BTreeMap<String, Vec<u8>>) -> BundleManifest {
    let mut digests = BTreeMap::new();
    for (name, content) in files {
        digests.insert(name.clone(), freelens_skills::sha256_hex(content));
    }
    BundleManifest {
        schema: BUNDLE_MANIFEST_SCHEMA.to_string(),
        package: DSH_PACKAGE_NAME.to_string(),
        files: digests,
    }
}

fn serialize_bundle_manifest(manifest: &BundleManifest) -> Result<Vec<u8>, InstallError> {
    let mut text = serde_json::to_string_pretty(manifest)
        .map_err(|error| InstallError::Serialization(error.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn parse_bundle_manifest(bytes: &[u8]) -> Result<BundleManifest, String> {
    let manifest: BundleManifest =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    if manifest.schema != BUNDLE_MANIFEST_SCHEMA {
        return Err(format!("unsupported schema `{}`", manifest.schema));
    }
    if manifest.package != DSH_PACKAGE_NAME {
        return Err(format!("unexpected package `{}`", manifest.package));
    }
    for (name, digest) in &manifest.files {
        if !BUNDLE_FILES.contains(&name.as_str()) {
            return Err(format!("unexpected bundle file `{name}`"));
        }
        if digest.len() != 64 || !digest.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!("invalid sha256 for bundle file `{name}`"));
        }
    }
    Ok(manifest)
}

fn load_bundle_manifest(path: &Path) -> Result<Loaded<BundleManifest>, InstallError> {
    match fs::read(path) {
        Ok(bytes) => Ok(match parse_bundle_manifest(&bytes) {
            Ok(manifest) => Loaded::Valid(manifest),
            Err(reason) => Loaded::Invalid(reason),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Loaded::Missing),
        Err(source) => Err(InstallError::Io {
            path: path.to_path_buf(),
            source,
        }),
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

fn plan_bundle_install(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    bundle_dir: &Path,
    manifest_path: &Path,
) -> Result<bool, InstallError> {
    let desired_files = desired_bundle_files(ctx)?;
    let desired_manifest = desired_bundle_manifest(&desired_files);
    let manifest_exists = fs::symlink_metadata(manifest_path).is_ok();
    let manifest_state = load_bundle_manifest(manifest_path)?;
    let mut content_changed = false;

    match manifest_state {
        Loaded::Invalid(reason) => {
            if !ctx.force {
                builder.conflict(
                    &manifest_path.to_string_lossy(),
                    format!("invalid DSH bundle manifest: {reason}"),
                );
                return Ok(false);
            }
            for (name, content) in &desired_files {
                let path = bundle_dir.join(name);
                let sha = freelens_skills::sha256_hex(content);
                match skills::read_file_optional(&path)? {
                    Some(_) => {
                        builder.update_file(ctx, &path, content.clone(), &sha);
                        content_changed = true;
                    }
                    None => {
                        builder.create_file(&path, content.clone(), &sha);
                        content_changed = true;
                    }
                }
            }
            let manifest_bytes = serialize_bundle_manifest(&desired_manifest)?;
            let manifest_sha = freelens_skills::sha256_hex(&manifest_bytes);
            builder.update_file(ctx, manifest_path, manifest_bytes, &manifest_sha);
            Ok(content_changed)
        }
        Loaded::Missing => {
            for (name, content) in &desired_files {
                let path = bundle_dir.join(name);
                let sha = freelens_skills::sha256_hex(content);
                let target = path.to_string_lossy().into_owned();
                match skills::read_file_optional(&path)? {
                    None => {
                        builder.create_file(&path, content.clone(), &sha);
                        content_changed = true;
                    }
                    Some(existing) => {
                        if existing == *content {
                            builder.keep(
                                &format!("bundle {name}"),
                                &format!("{target} already matches"),
                            );
                        } else if ctx.force {
                            builder.update_file(ctx, &path, content.clone(), &sha);
                            content_changed = true;
                        } else {
                            builder.conflict(
                                &target,
                                "existing unowned DSH bundle file differs; use --force to replace it",
                            );
                        }
                    }
                }
            }
            let manifest_bytes = serialize_bundle_manifest(&desired_manifest)?;
            let manifest_sha = freelens_skills::sha256_hex(&manifest_bytes);
            if manifest_exists {
                builder.update_file(ctx, manifest_path, manifest_bytes, &manifest_sha);
            } else {
                builder.create_file(manifest_path, manifest_bytes, &manifest_sha);
            }
            Ok(content_changed)
        }
        Loaded::Valid(manifest) => {
            for (name, content) in &desired_files {
                let path = bundle_dir.join(name);
                let sha = freelens_skills::sha256_hex(content);
                let target = path.to_string_lossy().into_owned();
                match skills::read_file_optional(&path)? {
                    None => {
                        builder.create_file(&path, content.clone(), &sha);
                        content_changed = true;
                    }
                    Some(existing) => {
                        if existing == *content {
                            builder.keep(
                                &format!("bundle {name}"),
                                &format!("{target} is up to date"),
                            );
                        } else {
                            let actual_sha = freelens_skills::sha256_hex(&existing);
                            let owned_unmodified = manifest
                                .files
                                .get(name)
                                .is_some_and(|recorded| recorded == &actual_sha);
                            if owned_unmodified || ctx.force {
                                builder.update_file(ctx, &path, content.clone(), &sha);
                                content_changed = true;
                            } else {
                                builder.conflict(
                                    &target,
                                    "owned DSH bundle file was modified locally",
                                );
                            }
                        }
                    }
                }
            }
            if manifest != desired_manifest {
                let manifest_bytes = serialize_bundle_manifest(&desired_manifest)?;
                let manifest_sha = freelens_skills::sha256_hex(&manifest_bytes);
                if manifest_exists {
                    builder.update_file(ctx, manifest_path, manifest_bytes, &manifest_sha);
                } else {
                    builder.create_file(manifest_path, manifest_bytes, &manifest_sha);
                }
            }
            Ok(content_changed)
        }
    }
}

fn plan_bundle_uninstall(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    bundle_dir: &Path,
    manifest_path: &Path,
) -> Result<(), InstallError> {
    match load_bundle_manifest(manifest_path)? {
        Loaded::Missing => {
            builder.status_line(format!(
                "bundle: no Freelens DSH bundle manifest at {}",
                manifest_path.to_string_lossy()
            ));
            return Ok(());
        }
        Loaded::Invalid(reason) => {
            return Err(InstallError::InvalidManifest {
                path: manifest_path.to_path_buf(),
                reason,
            });
        }
        Loaded::Valid(manifest) => {
            for (name, recorded_sha) in &manifest.files {
                let path = bundle_dir.join(name);
                let Some(bytes) = skills::read_file_optional(&path)? else {
                    continue;
                };
                let actual_sha = freelens_skills::sha256_hex(&bytes);
                if actual_sha == *recorded_sha || ctx.force {
                    builder.remove_file(ctx, &path, false);
                } else {
                    let target = path.to_string_lossy().into_owned();
                    builder.conflict(
                        &target,
                        "modified DSH bundle file; use --force to remove it",
                    );
                }
            }
            builder.remove_file(ctx, manifest_path, false);
            builder.remove_empty_dir(bundle_dir);
        }
    }
    Ok(())
}

fn check_bundle_status(
    ctx: &Ctx<'_>,
    bundle_dir: &Path,
    manifest_path: &Path,
) -> Result<StatusPart, InstallError> {
    let mut part = StatusPart::default();
    let desired_files = desired_bundle_files(ctx)?;
    let desired_manifest = desired_bundle_manifest(&desired_files);

    match load_bundle_manifest(manifest_path)? {
        Loaded::Missing => {
            if bundle_dir.is_dir() {
                part.present_any = true;
                part.lines.push(format!(
                    "bundle: directory {} exists without an ownership manifest",
                    bundle_dir.to_string_lossy()
                ));
                for (name, content) in &desired_files {
                    let path = bundle_dir.join(name);
                    if let Some(existing) = skills::read_file_optional(&path)?
                        && existing != *content
                    {
                        part.conflicts.push(ConflictRecord {
                            target: path.to_string_lossy().into_owned(),
                            reason: "existing unowned DSH bundle file differs".to_string(),
                        });
                    }
                }
            } else {
                part.lines.push(format!(
                    "bundle: not generated (no ownership manifest at {})",
                    manifest_path.to_string_lossy()
                ));
            }
        }
        Loaded::Invalid(reason) => {
            part.present_any = true;
            part.lines.push(format!(
                "bundle: invalid ownership manifest at {}",
                manifest_path.to_string_lossy()
            ));
            part.conflicts.push(ConflictRecord {
                target: manifest_path.to_string_lossy().into_owned(),
                reason: format!("invalid DSH bundle manifest: {reason}"),
            });
        }
        Loaded::Valid(manifest) => {
            part.present_any = true;
            let mut all_ok = manifest == desired_manifest;
            for (name, content) in &desired_files {
                let path = bundle_dir.join(name);
                let target = path.to_string_lossy().into_owned();
                let desired_sha = freelens_skills::sha256_hex(content);
                match skills::read_file_optional(&path)? {
                    None => {
                        all_ok = false;
                        part.lines.push(format!("bundle: missing {target}"));
                    }
                    Some(existing) => {
                        if existing == *content {
                            if manifest.files.get(name).map(String::as_str)
                                != Some(desired_sha.as_str())
                            {
                                all_ok = false;
                                part.lines.push(format!(
                                    "bundle: {target} is up to date but ownership manifest is stale"
                                ));
                            }
                        } else {
                            all_ok = false;
                            let actual_sha = freelens_skills::sha256_hex(&existing);
                            if manifest
                                .files
                                .get(name)
                                .is_some_and(|recorded| recorded == &actual_sha)
                            {
                                part.lines.push(format!(
                                    "bundle: {target} is outdated (for a different Freelens binary or content)"
                                ));
                            } else {
                                part.conflicts.push(ConflictRecord {
                                    target: target.clone(),
                                    reason: "owned DSH bundle file was modified locally"
                                        .to_string(),
                                });
                                part.lines
                                    .push(format!("bundle: {target} was modified locally"));
                            }
                        }
                    }
                }
            }
            part.all_ok = all_ok && part.conflicts.is_empty();
            if part.all_ok {
                part.lines.push(format!(
                    "bundle: generated and up to date at {}",
                    bundle_dir.to_string_lossy()
                ));
            }
        }
    }

    Ok(part)
}

pub(crate) fn install(ctx: &Ctx<'_>) -> Result<InstallReport, InstallError> {
    let profile = ctx.profile.clone().ok_or(InstallError::MissingProfile)?;
    let mut builder = PlanBuilder::new();
    let skills_root = skills::skills_root(AgentKind::Dsh, &ctx.home);
    skills::plan_install(ctx, &mut builder, &skills_root)?;
    let (bundle_dir, manifest_path) = bundle_paths(ctx);
    let content_changed = plan_bundle_install(ctx, &mut builder, &bundle_dir, &manifest_path)?;
    let bundle_dir_display = bundle_dir.to_string_lossy().into_owned();

    let mut verification = None;
    if runner::resolve_cli(ctx, "dsh").is_none() {
        if ctx.apply {
            return Err(InstallError::CliNotFound {
                cli: "dsh",
                hint: runner::cli_hint("dsh"),
            });
        }
        builder.warn(
            "`dsh` CLI not found on PATH; the registration command is planned but `--apply` will fail until it is installed",
        );
        builder.run_cli(
            "dsh",
            vec![
                "plugin".to_string(),
                "--profile".to_string(),
                profile.clone(),
                "add".to_string(),
                bundle_dir_display,
            ],
        );
    } else {
        let dump_args = vec![
            "--profile".to_string(),
            profile.clone(),
            "--dump-config".to_string(),
        ];
        let probe = runner::run_probe(ctx, "dsh", &dump_args)?.ok_or_else(|| {
            InstallError::CliNotFound {
                cli: "dsh",
                hint: runner::cli_hint("dsh"),
            }
        })?;
        let has_marker = probe.success && probe.stdout.contains("freelens-mcp");
        let matches = has_marker && probe.stdout.contains(&ctx.binary_display);
        let add_args = vec![
            "plugin".to_string(),
            "--profile".to_string(),
            profile.clone(),
            "add".to_string(),
            bundle_dir_display,
        ];
        let remove_args = vec![
            "plugin".to_string(),
            "--profile".to_string(),
            profile.clone(),
            "remove".to_string(),
            DSH_PACKAGE_NAME.to_string(),
        ];
        if has_marker && matches {
            if content_changed {
                builder.run_cli("dsh", add_args);
            } else {
                builder.keep(
                    "mcp",
                    &format!("DSH profile `{profile}` already registers `freelens-mcp`"),
                );
            }
        } else if has_marker {
            if ctx.force {
                builder.run_cli("dsh", remove_args);
                builder.run_cli("dsh", add_args);
            } else {
                builder.conflict(
                    "dsh mcp registration `freelens-mcp`",
                    "DSH profile has a `freelens-mcp` row with a different command; use --force to replace it",
                );
            }
        } else {
            builder.run_cli("dsh", add_args);
        }
        verification = Some(Verification::DshDump {
            profile: profile.clone(),
            expect_present: true,
            binary: ctx.binary_display.clone(),
        });
    }

    finish_mutation(
        ctx,
        builder,
        ReportOperation::Install,
        verification.as_ref(),
    )
}

pub(crate) fn uninstall(ctx: &Ctx<'_>) -> Result<InstallReport, InstallError> {
    let profile = ctx.profile.clone().ok_or(InstallError::MissingProfile)?;
    let mut builder = PlanBuilder::new();

    let mut verification = None;
    let remove_args = vec![
        "plugin".to_string(),
        "--profile".to_string(),
        profile.clone(),
        "remove".to_string(),
        DSH_PACKAGE_NAME.to_string(),
    ];
    let dump_args = vec![
        "--profile".to_string(),
        profile.clone(),
        "--dump-config".to_string(),
    ];
    if runner::resolve_cli(ctx, "dsh").is_none() {
        if ctx.apply {
            return Err(InstallError::CliNotFound {
                cli: "dsh",
                hint: runner::cli_hint("dsh"),
            });
        }
        builder.warn(
            "`dsh` CLI not found on PATH; the removal command is planned but `--apply` will fail until it is installed",
        );
        builder.run_cli("dsh", remove_args);
    } else {
        let probe = runner::run_probe(ctx, "dsh", &dump_args)?.ok_or_else(|| {
            InstallError::CliNotFound {
                cli: "dsh",
                hint: runner::cli_hint("dsh"),
            }
        })?;
        if probe.success && probe.stdout.contains("freelens-mcp") {
            builder.run_cli("dsh", remove_args);
        } else {
            builder.keep(
                "mcp",
                &format!("DSH profile `{profile}` does not register `freelens-mcp`"),
            );
        }
        verification = Some(Verification::DshDump {
            profile,
            expect_present: false,
            binary: ctx.binary_display.clone(),
        });
    }

    let skills_root = skills::skills_root(AgentKind::Dsh, &ctx.home);
    skills::plan_uninstall(ctx, &mut builder, &skills_root)?;
    let (bundle_dir, manifest_path) = bundle_paths(ctx);
    plan_bundle_uninstall(ctx, &mut builder, &bundle_dir, &manifest_path)?;

    finish_mutation(
        ctx,
        builder,
        ReportOperation::Uninstall,
        verification.as_ref(),
    )
}

pub(crate) fn status(ctx: &Ctx<'_>) -> Result<InstallReport, InstallError> {
    let profile = ctx.profile.clone().ok_or(InstallError::MissingProfile)?;
    let mut builder = PlanBuilder::new();
    let skills_root = skills::skills_root(AgentKind::Dsh, &ctx.home);
    let skills_part = skills::check_status(ctx, &skills_root)?;
    let skills_all_ok = skills_part.all_ok;
    let skills_present_any = skills_part.present_any;
    append_status_part(&mut builder, skills_part);

    let (bundle_dir, manifest_path) = bundle_paths(ctx);
    let bundle_part = check_bundle_status(ctx, &bundle_dir, &manifest_path)?;
    let bundle_all_ok = bundle_part.all_ok;
    let bundle_present_any = bundle_part.present_any;
    append_status_part(&mut builder, bundle_part);

    let mut mcp_present = false;
    let mut mcp_ok = false;
    let mut mcp_unknown = false;
    if runner::resolve_cli(ctx, "dsh").is_none() {
        mcp_unknown = true;
        builder.warn("`dsh` CLI not found on PATH; cannot check profile registration");
        builder.status_line(format!(
            "mcp: unknown (`dsh` CLI not found; profile `{profile}`)"
        ));
    } else {
        let dump_args = vec![
            "--profile".to_string(),
            profile.clone(),
            "--dump-config".to_string(),
        ];
        let probe = runner::run_probe(ctx, "dsh", &dump_args)?.ok_or_else(|| {
            InstallError::CliNotFound {
                cli: "dsh",
                hint: runner::cli_hint("dsh"),
            }
        })?;
        if probe.success && probe.stdout.contains("freelens-mcp") {
            mcp_present = true;
            if probe.stdout.contains(&ctx.binary_display) {
                mcp_ok = true;
                builder.status_line(format!(
                    "mcp: registered in DSH profile `{profile}` and matches the Freelens command"
                ));
            } else {
                builder.conflict(
                    "dsh mcp registration `freelens-mcp`",
                    format!(
                        "DSH profile `{profile}` has a `freelens-mcp` row with a different command"
                    ),
                );
                builder.status_line(format!(
                    "mcp: registered in DSH profile `{profile}` with a different command"
                ));
            }
        } else {
            builder.status_line(format!(
                "mcp: not registered in DSH profile `{profile}` (`dsh --profile {profile} --dump-config`)"
            ));
        }
    }

    let has_conflicts = !builder.conflicts.is_empty();
    let (status, installed) = if has_conflicts {
        (ReportStatus::Conflict, false)
    } else if mcp_ok && skills_all_ok && bundle_all_ok {
        (ReportStatus::Installed, true)
    } else if mcp_ok
        || mcp_present
        || skills_present_any
        || bundle_present_any
        || (mcp_unknown && skills_all_ok && bundle_all_ok)
    {
        (ReportStatus::Partial, false)
    } else {
        (ReportStatus::NotInstalled, false)
    };
    Ok(finish_status(ctx, builder, status, installed))
}
