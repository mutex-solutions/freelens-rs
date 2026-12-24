//! CLI commands for sandboxed extensions and CLI/TUI plugins.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

use clap::Subcommand;
use freelens_core::{AuditEvent, CoreError, StatePaths, append_audit};
use freelens_extensions::{
    BrokerContext, EXTENSION_MANIFEST_FILE, ExtensionManifest, ExtensionRegistry, PluginRegistry,
    handle_broker_request, load_catalog, render_plugin_args, run_plugin,
};
use serde_json::json;

use crate::format::{Envelope, OutputFormat, parse_output, print_envelope, render_table};
use crate::{Cli, Command};

#[derive(Debug, Clone, Subcommand)]
pub enum ExtensionsCommand {
    /// List installed sandboxed extensions
    List,
    /// Show one installed extension
    Show { name: String },
    /// Install an extension from a source directory with freelens-extension.json
    Install { dir: PathBuf },
    /// Remove an installed extension
    Remove { name: String },
    /// Enable an installed extension
    Enable { name: String },
    /// Disable an installed extension
    Disable { name: String },
    /// Print the sandboxed HTML of an enabled extension
    Ui { name: String },
    /// Call the capability broker for an installed extension (debug/author tool)
    Broker {
        name: String,
        method: String,
        /// JSON object of parameters
        #[arg(long, value_name = "JSON")]
        params: Option<String>,
    },
    /// Run a sandboxed WASM extension's exported handler with JSON input
    RunWasm {
        name: String,
        /// Method name passed in the request JSON
        method: String,
        /// JSON object of parameters
        #[arg(long, value_name = "JSON")]
        params: Option<String>,
    },
    /// Verify an installed extension's Ed25519 signature against trusted keys
    Verify { name: String },
    /// List entries in a marketplace catalog (JSON/YAML)
    Catalog {
        /// Catalog file path (default: FREELENS_MARKETPLACE_CATALOG or config path)
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Optional search query over name/description
        #[arg(long, value_name = "TEXT")]
        query: Option<String>,
    },
    /// Install an extension by name from a marketplace catalog
    CatalogInstall {
        name: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
}

fn resolve_catalog_path(path: Option<PathBuf>) -> PathBuf {
    if let Some(path) = path {
        return path;
    }
    if let Ok(env_path) = std::env::var("FREELENS_MARKETPLACE_CATALOG")
        && !env_path.trim().is_empty()
    {
        return PathBuf::from(env_path);
    }
    if let Ok(config) = std::env::var("XDG_CONFIG_HOME")
        && !config.trim().is_empty()
    {
        return PathBuf::from(config)
            .join("freelens")
            .join("marketplace.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("freelens")
            .join("marketplace.json");
    }
    StatePaths::default().root.join("marketplace.json")
}

#[derive(Debug, Clone, Subcommand)]
pub enum PluginCommand {
    /// List installed CLI/TUI plugins
    List,
    /// Show one plugin manifest
    Get { name: String },
    /// Install a plugin manifest (JSON or YAML) from a file
    Install { file: PathBuf },
    /// Remove a plugin manifest
    Remove { name: String },
    /// Run a plugin with placeholder values
    Run {
        name: String,
        /// Placeholder value as key=value (repeatable)
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        args: Vec<String>,
        /// Override timeout seconds (clamped 1..=300)
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
    },
    /// Render the argv for a plugin without running it
    Render {
        name: String,
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        args: Vec<String>,
    },
}

pub async fn dispatch(cli: &Cli, command: Command) -> Option<Result<i32, CoreError>> {
    match command {
        Command::Extensions(command) => Some(run_extensions(cli, command).await),
        Command::Plugin(command) => Some(run_plugin_cmd(cli, command).await),
        _ => None,
    }
}

fn ext_err(err: freelens_extensions::ExtensionError) -> CoreError {
    match err {
        freelens_extensions::ExtensionError::Core(err) => err,
        freelens_extensions::ExtensionError::NotFound(what) => CoreError::NotFound(what),
        _ => CoreError::Other(err.to_string()),
    }
}

async fn run_extensions(cli: &Cli, command: ExtensionsCommand) -> Result<i32, CoreError> {
    let registry = ExtensionRegistry::default();
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        ExtensionsCommand::List => {
            let items = registry.list().map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&items, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    let headers: Vec<String> = [
                        "NAME",
                        "VERSION",
                        "ENABLED",
                        "UI",
                        "WASM",
                        "CHECKSUM",
                        "PERMISSIONS",
                        "DESCRIPTION",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = items
                        .iter()
                        .map(|item| {
                            vec![
                                item.name.clone(),
                                item.version.clone(),
                                item.enabled.to_string(),
                                item.has_ui.to_string(),
                                item.has_wasm.to_string(),
                                item.checksum_ok.to_string(),
                                item.permissions
                                    .iter()
                                    .map(|p| p.as_str().to_string())
                                    .collect::<Vec<_>>()
                                    .join(","),
                                item.description.clone(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        ExtensionsCommand::Show { name } => {
            let item = registry.get(&name).map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&item, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!("Name:        {}", item.name);
                    println!("Version:     {}", item.version);
                    println!("Description: {}", item.description);
                    println!("Enabled:     {}", item.enabled);
                    println!("Path:        {}", item.path.display());
                    println!("Checksum OK: {}", item.checksum_ok);
                    println!("UI:          {}", item.has_ui);
                    println!("WASM:        {}", item.has_wasm);
                    println!(
                        "Signature:   {}",
                        if item.signature_present {
                            "present"
                        } else {
                            "none"
                        }
                    );
                    println!(
                        "Permissions: {}",
                        item.permissions
                            .iter()
                            .map(|p| p.as_str().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            Ok(0)
        }
        ExtensionsCommand::Install { dir } => {
            let installed = registry.install_from_dir(&dir).map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&installed, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => println!(
                    "Installed extension {} {} at {} (enabled: {})",
                    installed.name,
                    installed.version,
                    installed.path.display(),
                    installed.enabled
                ),
            }
            Ok(0)
        }
        ExtensionsCommand::Remove { name } => {
            registry.remove(&name).map_err(ext_err)?;
            println!("Removed extension {name}");
            Ok(0)
        }
        ExtensionsCommand::Enable { name } => {
            registry.set_enabled(&name, true).map_err(ext_err)?;
            println!("Enabled extension {name}");
            Ok(0)
        }
        ExtensionsCommand::Disable { name } => {
            registry.set_enabled(&name, false).map_err(ext_err)?;
            println!("Disabled extension {name}");
            Ok(0)
        }
        ExtensionsCommand::Ui { name } => {
            let html = registry.read_ui_html(&name).map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(json!({"name": name, "html": html}), None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => print!("{html}"),
            }
            Ok(0)
        }
        ExtensionsCommand::RunWasm {
            name,
            method,
            params,
        } => {
            let params_value = match params.as_deref() {
                Some(raw) => serde_json::from_str(raw).map_err(|err| {
                    CoreError::InvalidArgument(format!("invalid --params JSON: {err}"))
                })?,
                None => json!({}),
            };
            let result = registry
                .run_wasm(&name, &method, params_value)
                .map_err(ext_err)?;
            let envelope = Envelope::new(
                json!({"name": name, "method": method, "result": result}),
                None,
            )?;
            print_envelope(
                &envelope,
                if format == OutputFormat::Table {
                    OutputFormat::Json
                } else {
                    format
                },
            )?;
            Ok(0)
        }
        ExtensionsCommand::Verify { name } => {
            registry
                .verify_installed_signature(&name)
                .map_err(ext_err)?;
            let envelope = Envelope::new(json!({"name": name, "valid": true}), None)?;
            print_envelope(
                &envelope,
                if format == OutputFormat::Table {
                    OutputFormat::Json
                } else {
                    format
                },
            )?;
            Ok(0)
        }
        ExtensionsCommand::Catalog { path, query } => {
            let catalog_path = resolve_catalog_path(path);
            let catalog = load_catalog(&catalog_path).map_err(ext_err)?;
            let needle = query.as_deref().map(str::to_ascii_lowercase);
            let entries: Vec<_> = catalog
                .entries
                .into_iter()
                .filter(|entry| {
                    let Some(needle) = needle.as_deref() else {
                        return true;
                    };
                    entry.name.to_ascii_lowercase().contains(needle)
                        || entry.description.to_ascii_lowercase().contains(needle)
                })
                .collect();
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope =
                        Envelope::new(json!({"path": catalog_path, "entries": entries}), None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!("Catalog: {}", catalog_path.display());
                    let headers: Vec<String> = [
                        "NAME",
                        "VERSION",
                        "PERMISSIONS",
                        "SOURCE",
                        "SIGNED",
                        "DESCRIPTION",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = entries
                        .iter()
                        .map(|entry| {
                            vec![
                                entry.name.clone(),
                                entry.version.clone(),
                                entry
                                    .permissions
                                    .iter()
                                    .map(|p| p.as_str().to_string())
                                    .collect::<Vec<_>>()
                                    .join(","),
                                entry.source.clone(),
                                entry.signature.is_some().to_string(),
                                entry.description.clone(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        ExtensionsCommand::CatalogInstall { name, path } => {
            let catalog_path = resolve_catalog_path(path);
            let installed = registry
                .install_from_catalog(&catalog_path, &name)
                .map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&installed, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => println!(
                    "Installed {} {} from catalog at {}",
                    installed.name,
                    installed.version,
                    installed.path.display()
                ),
            }
            Ok(0)
        }
        ExtensionsCommand::Broker {
            name,
            method,
            params,
        } => {
            let installed = registry.get(&name).map_err(ext_err)?;
            if !installed.enabled {
                return Err(CoreError::Approval(format!(
                    "extension {name} is disabled; enable it first"
                )));
            }
            let manifest_text =
                std::fs::read_to_string(installed.path.join(EXTENSION_MANIFEST_FILE))?;
            let manifest: ExtensionManifest = serde_json::from_str(&manifest_text)?;
            let params_value = match params.as_deref() {
                Some(raw) => serde_json::from_str(raw).map_err(|err| {
                    CoreError::InvalidArgument(format!("invalid --params JSON: {err}"))
                })?,
                None => json!({}),
            };
            let context = BrokerContext {
                state: StatePaths::default(),
                kubeconfig: cli.kubeconfig.clone(),
                client_label: format!("extension:{}", manifest.name),
            };
            let result = handle_broker_request(&manifest, &method, params_value, &context)
                .await
                .map_err(ext_err)?;
            let envelope = Envelope::new(result, None)?;
            print_envelope(&envelope, format)?;
            Ok(0)
        }
    }
}

fn parse_provided_args(raw_args: &[String]) -> Result<BTreeMap<String, String>, CoreError> {
    let mut provided = BTreeMap::new();
    for raw in raw_args {
        let (key, value) = raw.split_once('=').ok_or_else(|| {
            CoreError::InvalidArgument(format!("plugin --arg expects KEY=VALUE, got {raw:?}"))
        })?;
        if key.is_empty() {
            return Err(CoreError::InvalidArgument(
                "plugin --arg key cannot be empty".to_string(),
            ));
        }
        provided.insert(key.to_string(), value.to_string());
    }
    Ok(provided)
}

async fn run_plugin_cmd(cli: &Cli, command: PluginCommand) -> Result<i32, CoreError> {
    let registry = PluginRegistry::default();
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        PluginCommand::List => {
            let plugins = registry.list().map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&plugins, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    let headers: Vec<String> =
                        ["NAME", "RISK", "PLACEHOLDERS", "COMMAND", "DESCRIPTION"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                    let rows: Vec<Vec<String>> = plugins
                        .iter()
                        .map(|plugin| {
                            let placeholders = plugin
                                .placeholders
                                .iter()
                                .map(|p| p.name.clone())
                                .collect::<Vec<_>>()
                                .join(",");
                            let mut argv = vec![plugin.command.clone()];
                            argv.extend(plugin.args.iter().cloned());
                            vec![
                                plugin.name.clone(),
                                match plugin.risk {
                                    freelens_extensions::PluginRisk::ReadOnly => {
                                        "read_only".to_string()
                                    }
                                    freelens_extensions::PluginRisk::Mutating => {
                                        "mutating".to_string()
                                    }
                                },
                                placeholders,
                                argv.join(" "),
                                plugin.description.clone(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        PluginCommand::Get { name } => {
            let plugin = registry.get(&name).map_err(ext_err)?;
            if format == OutputFormat::Table {
                println!("{}", serde_json::to_string_pretty(&plugin)?);
            } else {
                let envelope = Envelope::new(&plugin, None)?;
                print_envelope(&envelope, format)?;
            }
            Ok(0)
        }
        PluginCommand::Install { file } => {
            let plugin = registry.install_file(&file).map_err(ext_err)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&plugin, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => println!("Installed plugin {} ({})", plugin.name, plugin.description),
            }
            Ok(0)
        }
        PluginCommand::Remove { name } => {
            registry.remove(&name).map_err(ext_err)?;
            println!("Removed plugin {name}");
            Ok(0)
        }
        PluginCommand::Render { name, args } => {
            let plugin = registry.get(&name).map_err(ext_err)?;
            let provided = parse_provided_args(&args)?;
            let rendered = render_plugin_args(&plugin, &provided).map_err(ext_err)?;
            if format == OutputFormat::Table {
                println!("{}", serde_json::to_string_pretty(&rendered)?);
            } else {
                let envelope = Envelope::new(json!({"argv": rendered}), None)?;
                print_envelope(&envelope, format)?;
            }
            Ok(0)
        }
        PluginCommand::Run {
            name,
            args,
            timeout,
        } => {
            let plugin = registry.get(&name).map_err(ext_err)?;
            let provided = parse_provided_args(&args)?;
            let rendered = render_plugin_args(&plugin, &provided).map_err(ext_err)?;
            if cli.dry_run.is_some() {
                let envelope = Envelope::new(
                    json!({"name": name, "argv": rendered, "dry_run": true}),
                    None,
                )?;
                print_envelope(
                    &envelope,
                    if format == OutputFormat::Table {
                        OutputFormat::Json
                    } else {
                        format
                    },
                )?;
                return Ok(0);
            }
            if plugin.requires_confirmation() {
                if cli.read_only {
                    return Err(CoreError::Approval(
                        "--read-only denies mutating plugins".to_string(),
                    ));
                }
                if !cli.yes {
                    let interactive = std::io::stdin().is_terminal()
                        && std::io::stdout().is_terminal()
                        && !cli.no_input;
                    if !interactive {
                        return Err(CoreError::Approval(format!(
                            "plugin {name} is marked mutating; rerun with --yes or in a TTY to confirm"
                        )));
                    }
                    eprintln!("Mutating plugin: {name} ({})", plugin.description);
                    eprintln!("Command: {} {}", plugin.command, rendered.join(" "));
                    eprint!("Run this plugin? [y/N] ");
                    let _ = std::io::stderr().flush();
                    let mut answer = String::new();
                    let _ = std::io::stdin().read_line(&mut answer);
                    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                        return Err(CoreError::Approval(format!(
                            "plugin {name} was not confirmed"
                        )));
                    }
                }
            } else if cli.read_only
                && matches!(plugin.risk, freelens_extensions::PluginRisk::Mutating)
            {
                return Err(CoreError::Approval(
                    "--read-only denies mutating plugins".to_string(),
                ));
            }
            let duration = timeout
                .map(|seconds| Duration::from_secs(seconds.clamp(1, 300)))
                .unwrap_or_else(|| plugin.timeout());
            let result = run_plugin(&plugin, &rendered, Some(duration))
                .await
                .map_err(ext_err)?;
            let paths = StatePaths::default();
            let mut audit = AuditEvent::new("action_executed");
            audit.client = Some("cli".to_string());
            audit.action = Some("plugin".to_string());
            audit.targets = vec![format!("plugin/{name}")];
            audit.outcome = Some(
                if result.timed_out {
                    "timeout"
                } else {
                    "executed"
                }
                .to_string(),
            );
            audit.detail = Some(format!(
                "plugin {name} {:?} exit {:?} timed_out={}",
                plugin.risk, result.exit_code, result.timed_out
            ));
            let _ = append_audit(&paths, &audit);
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(
                        json!({
                            "plugin": name,
                            "risk": plugin.risk,
                            "argv": rendered,
                            "result": result,
                        }),
                        None,
                    )?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    print!("{}", result.stdout);
                    eprint!("{}", result.stderr);
                    if result.truncated {
                        eprintln!(
                            "note: plugin output truncated ({} bytes omitted)",
                            result.omitted_bytes
                        );
                    }
                    if result.timed_out {
                        eprintln!("plugin timed out after {}s", duration.as_secs());
                    }
                }
            }
            if result.timed_out {
                return Ok(1);
            }
            Ok(result.exit_code.unwrap_or(1))
        }
    }
}
