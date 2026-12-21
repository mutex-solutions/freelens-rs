//! Skill directory ownership manifests and file planning.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::plan::{ConflictRecord, Ctx, Loaded, PlanBuilder, StatusPart};
use crate::{AgentKind, InstallError};

pub(crate) const SKILLS_MANIFEST_SCHEMA: &str = "freelens.skills-manifest/v1";
pub(crate) const SKILLS_MANIFEST_FILE: &str = ".freelens-manifest.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SkillsManifest {
    pub schema: String,
    pub owners: Vec<String>,
    pub skills: BTreeMap<String, SkillRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SkillRecord {
    pub sha256: String,
}

/// Directory that receives canonical skills for the given agent.
///
/// Claude Code reads `~/.claude/skills`; Codex and DSH share
/// `~/.agents/skills` (Codex user root and DSH's `user-agents` root).
pub(crate) fn skills_root(agent: AgentKind, home: &Path) -> PathBuf {
    match agent {
        AgentKind::Claude => home.join(".claude").join("skills"),
        AgentKind::Codex | AgentKind::Dsh => home.join(".agents").join("skills"),
    }
}

fn valid_owner(owner: &str) -> bool {
    AgentKind::ALL.iter().any(|agent| agent.as_str() == owner)
}

fn valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.contains("--") {
        return false;
    }
    let bytes = name.as_bytes();
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    if !first.is_ascii_lowercase() || !(last.is_ascii_lowercase() || last.is_ascii_digit()) {
        return false;
    }
    name.chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

fn parse_manifest(bytes: &[u8]) -> Result<SkillsManifest, String> {
    let manifest: SkillsManifest =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    if manifest.schema != SKILLS_MANIFEST_SCHEMA {
        return Err(format!("unsupported schema `{}`", manifest.schema));
    }
    if let Some(owner) = manifest.owners.iter().find(|owner| !valid_owner(owner)) {
        return Err(format!("unknown owner `{owner}`"));
    }
    if let Some(name) = manifest.skills.keys().find(|name| !valid_skill_name(name)) {
        return Err(format!("invalid skill name `{name}`"));
    }
    for (name, record) in &manifest.skills {
        if record.sha256.len() != 64 || !record.sha256.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!("invalid sha256 for skill `{name}`"));
        }
    }
    Ok(manifest)
}

pub(crate) fn load_manifest(path: &Path) -> Result<Loaded<SkillsManifest>, InstallError> {
    match fs::read(path) {
        Ok(bytes) => Ok(match parse_manifest(&bytes) {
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

pub(crate) fn read_file_optional(path: &Path) -> Result<Option<Vec<u8>>, InstallError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(InstallError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn desired_manifest(existing: Option<&SkillsManifest>, agent: AgentKind) -> SkillsManifest {
    let mut owners = existing
        .map(|manifest| manifest.owners.clone())
        .unwrap_or_default();
    let owner = agent.as_str().to_string();
    if !owners.contains(&owner) {
        owners.push(owner);
    }
    owners.sort();
    owners.dedup();

    let mut skills = existing
        .map(|manifest| manifest.skills.clone())
        .unwrap_or_default();
    for skill in freelens_skills::SKILLS {
        skills.insert(
            skill.name.to_string(),
            SkillRecord {
                sha256: freelens_skills::sha256_hex(skill.content),
            },
        );
    }

    SkillsManifest {
        schema: SKILLS_MANIFEST_SCHEMA.to_string(),
        owners,
        skills,
    }
}

fn serialize_manifest(manifest: &SkillsManifest) -> Result<Vec<u8>, InstallError> {
    let mut text = serde_json::to_string_pretty(manifest)
        .map_err(|error| InstallError::Serialization(error.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

/// Plan installation of the canonical skills and the ownership manifest.
pub(crate) fn plan_install(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    root: &Path,
) -> Result<(), InstallError> {
    let manifest_path = root.join(SKILLS_MANIFEST_FILE);
    let manifest_exists = fs::symlink_metadata(&manifest_path).is_ok();
    let manifest_state = load_manifest(&manifest_path)?;

    let (existing_manifest, manifest_invalid) = match manifest_state {
        Loaded::Missing => (None, None),
        Loaded::Valid(manifest) => (Some(manifest), None),
        Loaded::Invalid(reason) => {
            if !ctx.force {
                builder.conflict(
                    &manifest_path.to_string_lossy(),
                    format!("invalid ownership manifest: {reason}"),
                );
            }
            (None, Some(reason))
        }
    };
    let manifest_is_valid = manifest_invalid.is_none();

    for skill in freelens_skills::SKILLS {
        let path = root.join(skill.name).join("SKILL.md");
        let desired = skill.content.as_bytes();
        let desired_sha = freelens_skills::sha256_hex(desired);
        let target = path.to_string_lossy().into_owned();
        let record = existing_manifest
            .as_ref()
            .and_then(|manifest| manifest.skills.get(skill.name));

        match read_file_optional(&path)? {
            None => {
                builder.create_file(&path, desired.to_vec(), &desired_sha);
            }
            Some(bytes) => {
                let actual_sha = freelens_skills::sha256_hex(&bytes);
                if actual_sha == desired_sha {
                    if manifest_is_valid && record.is_some() {
                        builder.keep(
                            &format!("skill {}", skill.name),
                            &format!("{target} is up to date"),
                        );
                    } else if ctx.force {
                        builder.keep(
                            &format!("skill {}", skill.name),
                            &format!("{target} already matches; ownership will be recorded"),
                        );
                    } else {
                        builder.conflict(
                            &target,
                            if manifest_invalid.is_some() {
                                "invalid ownership manifest".to_string()
                            } else {
                                "existing unowned skill file; use --force to adopt it".to_string()
                            },
                        );
                    }
                } else {
                    let owned_unmodified = manifest_is_valid
                        && record.is_some_and(|record| record.sha256 == actual_sha);
                    if owned_unmodified || ctx.force {
                        builder.update_file(ctx, &path, desired.to_vec(), &desired_sha);
                    } else {
                        builder.conflict(
                            &target,
                            if record.is_some() {
                                "owned skill file was modified locally"
                            } else {
                                "existing unowned skill file differs"
                            },
                        );
                    }
                }
            }
        }
    }

    let desired = desired_manifest(existing_manifest.as_ref(), ctx.agent);
    let manifest_changed = match &existing_manifest {
        Some(existing) => *existing != desired,
        None => true,
    };
    if manifest_changed && (manifest_is_valid || ctx.force) {
        let bytes = serialize_manifest(&desired)?;
        let sha = freelens_skills::sha256_hex(&bytes);
        if manifest_exists {
            builder.update_file(ctx, &manifest_path, bytes, &sha);
        } else {
            builder.create_file(&manifest_path, bytes, &sha);
        }
    }

    Ok(())
}

/// Plan removal of skills owned by `ctx.agent`.
pub(crate) fn plan_uninstall(
    ctx: &Ctx<'_>,
    builder: &mut PlanBuilder,
    root: &Path,
) -> Result<(), InstallError> {
    let manifest_path = root.join(SKILLS_MANIFEST_FILE);
    let manifest = match load_manifest(&manifest_path)? {
        Loaded::Missing => {
            builder.status_line(format!(
                "skills: no Freelens ownership manifest at {}",
                manifest_path.to_string_lossy()
            ));
            return Ok(());
        }
        Loaded::Invalid(reason) => {
            return Err(InstallError::InvalidManifest {
                path: manifest_path,
                reason,
            });
        }
        Loaded::Valid(manifest) => manifest,
    };

    if !manifest
        .owners
        .iter()
        .any(|owner| owner == ctx.agent.as_str())
    {
        builder.keep("skills", &format!("no skills owned by {}", ctx.agent));
        return Ok(());
    }

    let remaining: Vec<String> = manifest
        .owners
        .iter()
        .filter(|owner| owner.as_str() != ctx.agent.as_str())
        .cloned()
        .collect();
    if remaining.is_empty() {
        for (name, record) in &manifest.skills {
            let path = root.join(name).join("SKILL.md");
            let Some(bytes) = read_file_optional(&path)? else {
                continue;
            };
            let actual_sha = freelens_skills::sha256_hex(&bytes);
            if actual_sha == record.sha256 || ctx.force {
                builder.remove_file(ctx, &path, true);
            } else {
                let target = path.to_string_lossy().into_owned();
                builder.conflict(
                    &target,
                    "owned skill file was modified locally; use --force to remove it",
                );
            }
        }
        builder.remove_file(ctx, &manifest_path, false);
    } else {
        let mut desired = manifest.clone();
        desired.owners = remaining;
        desired.owners.sort();
        desired.owners.dedup();
        if desired != manifest {
            let bytes = serialize_manifest(&desired)?;
            let sha = freelens_skills::sha256_hex(&bytes);
            builder.update_file(ctx, &manifest_path, bytes, &sha);
        }
    }

    Ok(())
}

/// Inspect skills state for status reporting.
pub(crate) fn check_status(ctx: &Ctx<'_>, root: &Path) -> Result<StatusPart, InstallError> {
    let manifest_path = root.join(SKILLS_MANIFEST_FILE);
    let mut part = StatusPart::default();

    match load_manifest(&manifest_path)? {
        Loaded::Missing => {
            let unowned = freelens_skills::SKILLS.iter().find_map(|skill| {
                let path = root.join(skill.name).join("SKILL.md");
                fs::symlink_metadata(&path).is_ok().then_some(path)
            });
            if let Some(path) = unowned {
                part.present_any = true;
                part.lines.push(format!(
                    "skills: unowned skill files found under {} (no ownership manifest)",
                    root.to_string_lossy()
                ));
                part.conflicts.push(ConflictRecord {
                    target: path.to_string_lossy().into_owned(),
                    reason: "existing unowned skill file; install requires --force to adopt"
                        .to_string(),
                });
            } else {
                part.lines.push(format!(
                    "skills: not installed (no ownership manifest at {})",
                    manifest_path.to_string_lossy()
                ));
            }
        }
        Loaded::Invalid(reason) => {
            part.present_any = true;
            part.lines.push(format!(
                "skills: invalid ownership manifest at {}",
                manifest_path.to_string_lossy()
            ));
            part.conflicts.push(ConflictRecord {
                target: manifest_path.to_string_lossy().into_owned(),
                reason: format!("invalid ownership manifest: {reason}"),
            });
        }
        Loaded::Valid(manifest) => {
            if !manifest
                .owners
                .iter()
                .any(|owner| owner == ctx.agent.as_str())
            {
                let owners = if manifest.owners.is_empty() {
                    "none".to_string()
                } else {
                    manifest.owners.join(", ")
                };
                part.lines.push(format!(
                    "skills: not installed for {} (manifest owners: {owners})",
                    ctx.agent
                ));
                return Ok(part);
            }

            part.present_any = true;
            let mut all_ok = true;
            for skill in freelens_skills::SKILLS {
                let path = root.join(skill.name).join("SKILL.md");
                let target = path.to_string_lossy().into_owned();
                let desired_sha = freelens_skills::sha256_hex(skill.content);
                let record = manifest.skills.get(skill.name);
                match read_file_optional(&path)? {
                    None => {
                        all_ok = false;
                        part.lines.push(format!("skills: missing {target}"));
                    }
                    Some(bytes) => {
                        let actual_sha = freelens_skills::sha256_hex(&bytes);
                        if actual_sha != desired_sha {
                            all_ok = false;
                            if record.is_some_and(|record| record.sha256 == actual_sha) {
                                part.lines.push(format!(
                                    "skills: {target} is outdated (differs from canonical content)"
                                ));
                            } else {
                                part.conflicts.push(ConflictRecord {
                                    target: target.clone(),
                                    reason: "owned skill file was modified locally".to_string(),
                                });
                                part.lines
                                    .push(format!("skills: {target} was modified locally"));
                            }
                        } else if record.map(|record| record.sha256.as_str())
                            != Some(desired_sha.as_str())
                        {
                            all_ok = false;
                            part.lines.push(format!(
                                "skills: {target} is up to date but ownership manifest is stale"
                            ));
                        }
                    }
                }
            }
            part.all_ok = all_ok && part.conflicts.is_empty();
            if part.all_ok {
                part.lines.push(format!(
                    "skills: installed and up to date at {} (owned by {})",
                    root.to_string_lossy(),
                    ctx.agent
                ));
            }
        }
    }

    Ok(part)
}
