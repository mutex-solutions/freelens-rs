//! Implementations of the `freelens` CLI commands.

use std::collections::BTreeSet;
use std::io::Write;

use chrono::Utc;
use freelens_core::{
    CanIRequest, ConnectOptions, CoreError, EventQuery, LogOptions, ResourceCatalog, ResourceQuery,
    ResourceSummary, Session, VERSION, can_i, diagnose_workload, events_for_object,
    filter_log_lines, follow_pod_logs, format_cpu_millicores, format_memory_mib, get_resource,
    list_contexts, list_events, list_resources, load_kubeconfig, pod_containers, pod_logs,
    redact_for_agent, redact_text, resolve_single_container, resource_value, summarize_resource,
    top_nodes, top_pods, truncate_log_text,
};
use serde_json::{Value, json};

use crate::format::{
    Envelope, OutputFormat, json_list, parse_output, parse_since_seconds, parse_timeout,
    print_envelope, print_json, print_yaml, render_table, summary_table,
};
use crate::schema::schema_json;
use crate::{
    AgentCommand, ApiResourcesArgs, AuthCommand, Cli, Command, ContextsCommand, DescribeArgs,
    DiagnoseArgs, EventsArgs, ExplainArgs, GetArgs, LogsArgs, TopCommand,
};

pub async fn run(cli: Cli) -> Result<i32, CoreError> {
    parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    {
        let _accepted_global_flags = (
            cli.read_only,
            cli.no_input,
            cli.yes,
            cli.quiet,
            &cli.log_level,
            cli.no_color,
            &cli.config,
        );
    }
    let command = cli.command.clone();
    if let Some(result) = crate::mutate::dispatch(&cli, command.clone()).await {
        return result;
    }
    if let Some(result) = crate::insights_cmd::dispatch(&cli, command.clone()).await {
        return result;
    }
    if let Some(result) = crate::ext_cmd::dispatch(&cli, command.clone()).await {
        return result;
    }
    match command {
        Command::Contexts(contexts) => run_contexts(&cli, contexts).await,
        Command::Get(args) => run_get(&cli, args).await,
        Command::Describe(args) => run_describe(&cli, args).await,
        Command::Logs(args) => run_logs(&cli, args).await,
        Command::Events(args) => run_events(&cli, args).await,
        Command::Top(command) => run_top(&cli, command).await,
        Command::Auth(command) => run_auth(&cli, command).await,
        Command::ApiResources(args) => run_api_resources(&cli, args).await,
        Command::ApiVersions => run_api_versions(&cli).await,
        Command::Explain(args) => run_explain(&cli, args).await,
        Command::Diagnose(args) => run_diagnose(&cli, args).await,
        Command::Info => run_info(&cli).await,
        Command::Version => run_version(&cli).await,
        Command::Doctor => run_doctor(&cli).await,
        Command::Schema(args) => {
            let _ = args.json;
            print_json(&schema_json())?;
            Ok(0)
        }
        Command::Completion(args) => {
            use clap::CommandFactory;
            let mut cmd = Cli::command();
            clap_complete::generate(args.shell, &mut cmd, "freelens", &mut std::io::stdout());
            Ok(0)
        }
        Command::Mcp(args) => match args.transport.trim().to_ascii_lowercase().as_str() {
            "stdio" => {
                freelens_mcp::run_stdio(freelens_mcp::McpOptions {
                    read_only: args.read_only,
                })
                .await
                .map_err(|err| CoreError::Other(err.to_string()))?;
                Ok(0)
            }
            "http" => {
                let token_file = args.token_file.unwrap_or_else(|| {
                    freelens_core::StatePaths::default()
                        .root
                        .join("mcp.http.token")
                });
                freelens_mcp::run_http(
                    freelens_mcp::McpOptions {
                        read_only: args.read_only,
                    },
                    freelens_mcp::HttpOptions {
                        bind: args.bind,
                        token_file,
                    },
                )
                .await
                .map_err(|err| CoreError::Other(err.to_string()))?;
                Ok(0)
            }
            other => Err(CoreError::InvalidArgument(format!(
                "invalid MCP transport {other:?}; expected stdio or http"
            ))),
        },
        Command::Daemon(args) => crate::bridge_cmd::run_daemon(&cli, args).await,
        Command::Bridge(command) => crate::bridge_cmd::run_bridge(&cli, command).await,
        Command::Agent(command) => run_agent(command),
        Command::Tui(args) => {
            let options = connect_options(&cli)?;
            crate::tui::run(&options, args.read_only)
                .await
                .map_err(|err| CoreError::Other(err.to_string()))?;
            Ok(0)
        }
        _ => Err(CoreError::Other("unhandled command".to_string())),
    }
}

pub(crate) fn connect_options(cli: &Cli) -> Result<ConnectOptions, CoreError> {
    Ok(ConnectOptions {
        kubeconfig: cli.kubeconfig.clone(),
        context: cli.context.clone(),
        request_timeout: parse_timeout(cli.request_timeout.as_deref())?,
        default_namespace: None,
        as_user: cli.as_user.clone(),
        as_group: cli.as_group.clone(),
        as_uid: cli.as_uid.clone(),
        non_interactive_exec: false,
    })
}

pub(crate) async fn open_plain_session(cli: &Cli) -> Result<Session, CoreError> {
    let options = connect_options(cli)?;
    let mut session = Session::connect(&options).await?;
    session.enrich_identity().await;
    Ok(session)
}

pub(crate) async fn open_session(cli: &Cli) -> Result<(Session, ResourceCatalog), CoreError> {
    let options = connect_options(cli)?;
    let mut session = Session::connect(&options).await?;
    session.enrich_identity().await;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    Ok((session, catalog))
}

async fn run_contexts(cli: &Cli, contexts: ContextsCommand) -> Result<i32, CoreError> {
    let kubeconfig = load_kubeconfig(cli.kubeconfig.as_deref())?;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match contexts {
        ContextsCommand::List => {
            let infos = list_contexts(&kubeconfig);
            match format {
                OutputFormat::Json => print_json(&infos)?,
                OutputFormat::Yaml => print_yaml(&infos)?,
                OutputFormat::Name => {
                    for info in &infos {
                        println!("{}", info.name);
                    }
                }
                OutputFormat::Ndjson => {
                    for info in &infos {
                        println!("{}", serde_json::to_string(info)?);
                    }
                }
                OutputFormat::Table | OutputFormat::Wide => {
                    let headers: Vec<String> =
                        ["NAME", "CLUSTER", "USER", "NAMESPACE", "SERVER", "CURRENT"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                    let rows: Vec<Vec<String>> = infos
                        .iter()
                        .map(|info| {
                            vec![
                                info.name.clone(),
                                info.cluster.clone(),
                                info.user.clone().unwrap_or_default(),
                                info.namespace.clone().unwrap_or_default(),
                                info.server.clone().unwrap_or_default(),
                                if info.current {
                                    "*".to_string()
                                } else {
                                    String::new()
                                },
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
        }
        ContextsCommand::Current => {
            let current = kubeconfig.current_context.clone().ok_or_else(|| {
                CoreError::InvalidArgument("no current-context set in kubeconfig".to_string())
            })?;
            match format {
                OutputFormat::Json => print_json(&serde_json::json!({"currentContext": current}))?,
                OutputFormat::Yaml => print_yaml(&serde_json::json!({"currentContext": current}))?,
                _ => println!("{current}"),
            }
        }
    }
    Ok(0)
}

async fn run_get(cli: &Cli, args: GetArgs) -> Result<i32, CoreError> {
    let (resource_arg, name_from_slash) = match args.resource.split_once('/') {
        Some((resource, name)) => (resource.to_string(), Some(name.to_string())),
        None => (args.resource.clone(), None),
    };
    if args.name.is_some() && name_from_slash.is_some() {
        return Err(CoreError::InvalidArgument(
            "specify the name either as `resource name` or as `resource/name`, not both"
                .to_string(),
        ));
    }
    let name = args.name.clone().or(name_from_slash);
    if name.as_deref() == Some("") {
        return Err(CoreError::InvalidArgument(
            "resource name after `/` cannot be empty".to_string(),
        ));
    }

    let (session, catalog) = open_session(cli).await?;
    let descriptor = catalog.resolve(&resource_arg)?;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;

    if args.watch || args.watch_only {
        let namespace = if descriptor.namespaced {
            session.namespace_for(cli.namespace.as_deref(), cli.all_namespaces)
        } else {
            None
        };
        let mut field_selector = args.field_selector.clone().filter(|s| !s.is_empty());
        if let Some(name) = name.as_deref() {
            field_selector = Some(match field_selector {
                Some(existing) => format!("{existing},metadata.name={name}"),
                None => format!("metadata.name={name}"),
            });
        }
        let query = freelens_core::ResourceQuery {
            label_selector: args.selector.clone().filter(|s| !s.is_empty()),
            field_selector,
            limit: args.limit,
            continue_token: None,
        };
        let watch_events = args.output_watch_events;
        let redact_secret = descriptor.kind == "Secret" && !args.show_secrets;
        let mut seq = 0u64;
        let watch_future = freelens_core::watch_resources(
            &session,
            &descriptor,
            namespace.as_deref(),
            &query,
            args.watch_only,
            move |update| {
                seq += 1;
                let ts = Utc::now().to_rfc3339();
                let object = update.object.map(|mut value| {
                    if redact_secret {
                        value = freelens_core::redact_for_agent(&value, false);
                    }
                    value
                });
                let line = if watch_events {
                    json!({
                        "type": update.event,
                        "seq": seq,
                        "ts": ts,
                        "object": object,
                        "error": update.error,
                    })
                } else if let Some(value) = object {
                    json!({"type": update.event, "seq": seq, "ts": ts, "object": value})
                } else {
                    json!({
                        "type": update.event,
                        "seq": seq,
                        "ts": ts,
                        "error": update.error,
                    })
                };
                println!("{line}");
                let _ = std::io::stdout().flush();
                true
            },
        );
        tokio::pin!(watch_future);
        return tokio::select! {
            result = &mut watch_future => result.map(|_| 0),
            _ = tokio::signal::ctrl_c() => Ok(0),
        };
    }

    if let Some(name) = name {
        if descriptor.namespaced && cli.all_namespaces {
            return Err(CoreError::InvalidArgument(
                "cannot get a named namespace-scoped resource with -A/--all-namespaces".to_string(),
            ));
        }
        let namespace = if descriptor.namespaced {
            session.namespace_for(cli.namespace.as_deref(), false)
        } else {
            None
        };
        let object =
            get_resource(&session, &descriptor, &name, namespace.as_deref(), false).await?;
        let mut value = resource_value(&object)?;
        if descriptor.kind == "Secret" && !args.show_secrets {
            value = redact_for_agent(&value, false);
        }
        match format {
            OutputFormat::Table | OutputFormat::Wide => {
                let summary = summarize_resource(&value, Utc::now());
                print!(
                    "{}",
                    summary_table(
                        &[summary],
                        &descriptor.kind,
                        descriptor.namespaced,
                        false,
                        format == OutputFormat::Wide,
                    )
                );
            }
            OutputFormat::Json => print_json(&value)?,
            OutputFormat::Yaml => print_yaml(&value)?,
            OutputFormat::Name => println!("{}/{}", descriptor.kind.to_ascii_lowercase(), name),
            OutputFormat::Ndjson => println!("{}", serde_json::to_string(&value)?),
        }
        return Ok(0);
    }

    let namespace = if descriptor.namespaced {
        session.namespace_for(cli.namespace.as_deref(), cli.all_namespaces)
    } else {
        None
    };
    let query = ResourceQuery {
        label_selector: args.selector.clone().filter(|s| !s.is_empty()),
        field_selector: args.field_selector.clone().filter(|s| !s.is_empty()),
        limit: args.limit,
        continue_token: args.continue_token.clone().filter(|s| !s.is_empty()),
    };
    let listed = list_resources(&session, &descriptor, namespace.as_deref(), &query).await?;

    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let mut value = listed.to_value()?;
            if descriptor.kind == "Secret"
                && !args.show_secrets
                && let Some(items) = value.get_mut("items").and_then(|v| v.as_array_mut())
            {
                for item in items {
                    *item = redact_for_agent(item, false);
                }
            }
            if format == OutputFormat::Json {
                print_json(&value)?;
            } else {
                print_yaml(&value)?;
            }
        }
        OutputFormat::Ndjson => {
            for item in listed.items() {
                let mut value = serde_json::to_value(item)?;
                if descriptor.kind == "Secret" && !args.show_secrets {
                    value = redact_for_agent(&value, false);
                }
                println!("{}", serde_json::to_string(&value)?);
            }
        }
        OutputFormat::Name => {
            for item in listed.items() {
                let value = serde_json::to_value(item)?;
                let summary = summarize_resource(&value, Utc::now());
                println!("{}/{}", descriptor.kind.to_ascii_lowercase(), summary.name);
            }
        }
        OutputFormat::Table | OutputFormat::Wide => {
            let now = Utc::now();
            let summaries: Vec<ResourceSummary> = listed
                .items()
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .map(|value| summarize_resource(value, now))
                .collect();
            print!(
                "{}",
                summary_table(
                    &summaries,
                    &descriptor.kind,
                    descriptor.namespaced,
                    cli.all_namespaces || namespace.is_none(),
                    format == OutputFormat::Wide,
                )
            );
        }
    }
    if listed.truncated
        && !cli.quiet
        && let Some(token) = listed.continue_token.as_deref()
    {
        eprintln!("note: more results available; continue with --continue {token}");
    }
    Ok(0)
}

async fn run_describe(cli: &Cli, args: DescribeArgs) -> Result<i32, CoreError> {
    let (resource_arg, name_from_slash) = match args.resource.split_once('/') {
        Some((resource, name)) => (resource.to_string(), Some(name.to_string())),
        None => (args.resource.clone(), None),
    };
    let name = match args.name.clone().or(name_from_slash) {
        Some(name) if !name.is_empty() => name,
        _ => {
            return Err(CoreError::InvalidArgument(
                "describe requires a resource name: use `resource name` or `resource/name`"
                    .to_string(),
            ));
        }
    };
    let (session, catalog) = open_session(cli).await?;
    let descriptor = catalog.resolve(&resource_arg)?;
    let namespace = if descriptor.namespaced {
        session.namespace_for(cli.namespace.as_deref(), false)
    } else {
        None
    };
    let object = get_resource(&session, &descriptor, &name, namespace.as_deref(), false).await?;
    let raw_value = resource_value(&object)?;
    let value = if args.raw {
        raw_value.clone()
    } else {
        redact_for_agent(&raw_value, true)
    };
    let now = Utc::now();
    let summary = summarize_resource(&raw_value, now);

    let mut events: Vec<ResourceSummary> = Vec::new();
    if (descriptor.namespaced || namespace.is_some())
        && let Ok(all_events) = list_events(
            &session,
            &catalog,
            &EventQuery {
                namespace: namespace.clone(),
                all_namespaces: descriptor.namespaced && namespace.is_none(),
                field_selector: None,
                warning_only: false,
                limit: Some(300),
            },
        )
        .await
    {
        let uid = object.metadata.uid.as_deref();
        events = events_for_object(&all_events, Some(&descriptor.kind), &name, uid)
            .into_iter()
            .map(|event| summarize_resource(event, now))
            .collect();
    }

    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let mut envelope = Envelope::new(
                serde_json::json!({
                    "summary": summary,
                    "object": value,
                    "events": events,
                }),
                Some(session.identity()),
            )?;
            envelope = envelope.with_warnings(warning_events_missing(&events));
            print_envelope(&envelope, format)?;
        }
        OutputFormat::Name => println!("{}/{}", descriptor.kind.to_ascii_lowercase(), name),
        OutputFormat::Ndjson => println!("{}", serde_json::to_string(&value)?),
        OutputFormat::Table | OutputFormat::Wide => {
            print!(
                "{}",
                describe_text(&descriptor.kind, &value, &summary, &events)
            );
        }
    }
    Ok(0)
}

fn warning_events_missing(events: &[ResourceSummary]) -> Vec<String> {
    if events.is_empty() {
        vec!["no related events found (or events are not readable)".to_string()]
    } else {
        Vec::new()
    }
}

fn describe_text(
    kind: &str,
    value: &serde_json::Value,
    summary: &ResourceSummary,
    events: &[ResourceSummary],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("Name:         {}\n", summary.name));
    if let Some(namespace) = &summary.namespace {
        out.push_str(&format!("Namespace:    {namespace}\n"));
    }
    out.push_str(&format!("Kind:         {kind}\n"));
    if !summary.api_version.is_empty() {
        out.push_str(&format!("APIVersion:   {}\n", summary.api_version));
    }
    if let Some(uid) = &summary.uid {
        out.push_str(&format!("UID:          {uid}\n"));
    }
    if let Some(created) = &summary.created_at {
        out.push_str(&format!("Created:      {created} ({})\n", summary.age));
    }
    if !summary.status.is_empty() {
        out.push_str(&format!("Status:       {}\n", summary.status));
    }
    if let Some(ready) = &summary.ready {
        out.push_str(&format!("Ready:        {ready}\n"));
    }
    if let Some(restarts) = summary.restarts {
        out.push_str(&format!("Restarts:     {restarts}\n"));
    }
    if let Some(labels) = value
        .get("metadata")
        .and_then(|m| m.get("labels"))
        .and_then(|l| l.as_object())
        && !labels.is_empty()
    {
        let text = labels
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("Labels:       {text}\n"));
    }
    for (key, val) in &summary.columns {
        if !val.is_empty() {
            out.push_str(&format!("{key:13}: {val}\n"));
        }
    }
    if let Some(conditions) = value
        .get("status")
        .and_then(|s| s.get("conditions"))
        .and_then(|c| c.as_array())
        && !conditions.is_empty()
    {
        out.push_str("\nConditions:\n");
        for condition in conditions {
            let condition_type = condition.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let status = condition
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let reason = condition
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let message = condition
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            out.push_str(&format!(
                "  {condition_type}: {status} {reason} {message}\n"
            ));
        }
    }
    if let Some(containers) = value
        .get("spec")
        .and_then(|s| s.get("containers"))
        .and_then(|c| c.as_array())
        && !containers.is_empty()
        && value.get("spec").and_then(|s| s.get("template")).is_none()
    {
        out.push_str("\nContainers:\n");
        for container in containers {
            let name = container.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let image = container
                .get("image")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            out.push_str(&format!("  {name}: {image}\n"));
        }
    }
    if !events.is_empty() {
        out.push_str("\nEvents:\n");
        out.push_str(&summary_table(events, "Event", true, true, false));
    }
    out
}

async fn run_logs(cli: &Cli, args: LogsArgs) -> Result<i32, CoreError> {
    let since_seconds = match args.since.as_deref() {
        Some(raw) => Some(parse_since_seconds(raw)?),
        None => None,
    };
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    let (session, catalog) = open_session(cli).await?;

    let base_options = LogOptions {
        container: args.container.clone(),
        previous: args.previous,
        timestamps: args.timestamps,
        tail_lines: args.tail,
        since_seconds,
        limit_bytes: None,
        follow: args.follow,
    };

    if let Some(selector) = args.selector.as_deref().filter(|s| !s.is_empty()) {
        let descriptor = catalog.resolve("pods")?;
        let namespace = session.namespace_for(cli.namespace.as_deref(), cli.all_namespaces);
        let query = ResourceQuery {
            label_selector: Some(selector.to_string()),
            ..ResourceQuery::default()
        };
        let listed = list_resources(&session, &descriptor, namespace.as_deref(), &query).await?;
        if listed.items().is_empty() {
            if !cli.quiet {
                eprintln!("no pods matched selector {selector}");
            }
            return Ok(0);
        }
        let mut targets: Vec<(String, String, Option<String>)> = Vec::new();
        for pod in listed.items() {
            let pod_name = pod.metadata.name.clone().unwrap_or_default();
            let pod_ns = pod
                .metadata
                .namespace
                .clone()
                .or_else(|| namespace.clone())
                .unwrap_or_else(|| session.default_namespace().to_string());
            let containers = if args.all_containers {
                pod_containers(&session, &pod_ns, &pod_name).await?.0
            } else {
                match resolve_single_container(
                    &session,
                    &pod_ns,
                    &pod_name,
                    args.container.as_deref(),
                )
                .await
                {
                    Ok(container) => container.into_iter().collect(),
                    Err(err) => {
                        if !cli.quiet {
                            eprintln!("warning: {err}");
                        }
                        Vec::new()
                    }
                }
            };
            for container in containers {
                targets.push((pod_name.clone(), pod_ns.clone(), Some(container)));
            }
        }
        if targets.is_empty() {
            if !cli.quiet {
                eprintln!("no pods matched selector {selector}");
            }
            return Ok(0);
        }
        if args.follow && targets.len() > 1 {
            return Err(CoreError::InvalidArgument(
                "--follow requires a single pod/container; narrow --selector or --container"
                    .to_string(),
            ));
        }
        if args.follow {
            let (pod, ns, container) = targets.remove(0);
            let mut line_filter = args.grep.clone();
            let options = LogOptions {
                container,
                follow: true,
                ..base_options
            };
            let regex = match line_filter.take() {
                Some(pattern) => Some(regex::Regex::new(&pattern).map_err(|err| {
                    CoreError::InvalidArgument(format!("invalid grep pattern: {err}"))
                })?),
                None => None,
            };
            follow_pod_logs(&session, &ns, &pod, &options, |line| {
                if regex.as_ref().is_none_or(|re| re.is_match(line)) {
                    println!("{line}");
                }
            })
            .await?;
            return Ok(0);
        }

        let multiple = targets.len() > 1;
        let mut items = Vec::new();
        let mut combined = String::new();
        let mut warnings = Vec::new();
        for (pod, ns, container) in targets {
            let options = LogOptions {
                container: container.clone(),
                follow: false,
                ..base_options.clone()
            };
            match pod_logs(&session, &ns, &pod, &options).await {
                Ok(logs) => {
                    let prefix = if multiple {
                        format!("[{pod}/{}] ", container.as_deref().unwrap_or("-"))
                    } else {
                        String::new()
                    };
                    for line in logs.lines() {
                        combined.push_str(&prefix);
                        combined.push_str(line);
                        combined.push('\n');
                    }
                    items.push(serde_json::json!({
                        "pod": pod,
                        "namespace": ns,
                        "container": container,
                        "logs": logs,
                    }));
                }
                Err(err) => warnings.push(format!(
                    "{pod}/{}: {err}",
                    container.as_deref().unwrap_or("-")
                )),
            }
        }
        if items.is_empty() && !warnings.is_empty() {
            return Err(CoreError::Other(warnings.join("; ")));
        }
        let filtered = filter_log_lines(&combined, args.grep.as_deref())?;
        let (text, truncated, omitted) = match args.max_bytes {
            Some(limit) => truncate_log_text(&filtered, limit),
            None => (filtered, false, 0),
        };
        match format {
            OutputFormat::Json | OutputFormat::Yaml => {
                let envelope = Envelope::new(
                    serde_json::json!({"items": items}),
                    Some(session.identity()),
                )?
                .with_warnings(warnings)
                .truncated(truncated, None);
                print_envelope(&envelope, format)?;
            }
            _ => {
                print!("{text}");
                if !text.is_empty() && !text.ends_with('\n') {
                    println!();
                }
                if truncated && !cli.quiet {
                    eprintln!("note: output truncated ({omitted} bytes omitted)");
                }
                for warning in warnings {
                    if !cli.quiet {
                        eprintln!("warning: {warning}");
                    }
                }
            }
        }
        return Ok(0);
    }

    let raw_pod = args.pod.as_deref().ok_or_else(|| {
        CoreError::InvalidArgument("logs requires a pod name or --selector/-l".to_string())
    })?;
    let pod = match raw_pod.split_once('/') {
        Some((kind, name))
            if kind.eq_ignore_ascii_case("pod")
                || kind.eq_ignore_ascii_case("pods")
                || kind.eq_ignore_ascii_case("po") =>
        {
            name.to_string()
        }
        Some((kind, _)) => {
            return Err(CoreError::InvalidArgument(format!(
                "logs supports pods; got resource type {kind:?}"
            )));
        }
        None => raw_pod.to_string(),
    };
    if cli.all_namespaces {
        return Err(CoreError::InvalidArgument(
            "logs for a single pod does not accept -A/--all-namespaces".to_string(),
        ));
    }
    let namespace = session
        .namespace_for(cli.namespace.as_deref(), false)
        .ok_or_else(|| CoreError::InvalidArgument("namespace required".to_string()))?;
    let resolved_container =
        resolve_single_container(&session, &namespace, &pod, args.container.as_deref()).await?;

    if args.follow {
        if matches!(
            format,
            OutputFormat::Json | OutputFormat::Yaml | OutputFormat::Ndjson
        ) {
            return Err(CoreError::InvalidArgument(
                "--follow streams plain text and cannot be combined with structured output"
                    .to_string(),
            ));
        }
        let options = LogOptions {
            container: resolved_container.clone(),
            follow: true,
            ..base_options
        };
        let regex = match args.grep.as_deref().filter(|p| !p.is_empty()) {
            Some(pattern) => Some(regex::Regex::new(pattern).map_err(|err| {
                CoreError::InvalidArgument(format!("invalid grep pattern: {err}"))
            })?),
            None => None,
        };
        follow_pod_logs(&session, &namespace, &pod, &options, |line| {
            if regex.as_ref().is_none_or(|re| re.is_match(line)) {
                println!("{line}");
            }
        })
        .await?;
        return Ok(0);
    }

    let options = LogOptions {
        container: resolved_container.clone(),
        follow: false,
        ..base_options
    };
    let logs = pod_logs(&session, &namespace, &pod, &options).await?;
    let filtered = filter_log_lines(&logs, args.grep.as_deref())?;
    let (text, truncated, omitted) = match args.max_bytes {
        Some(limit) => truncate_log_text(&filtered, limit),
        None => (filtered, false, 0),
    };
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let envelope = Envelope::new(
                serde_json::json!({
                    "pod": pod,
                    "namespace": namespace,
                    "container": resolved_container,
                    "logs": redact_text(&text),
                }),
                Some(session.identity()),
            )?
            .truncated(truncated, None);
            print_envelope(&envelope, format)?;
        }
        OutputFormat::Ndjson => {
            println!(
                "{}",
                serde_json::to_string(&serde_json::json!({
                    "pod": pod,
                    "namespace": namespace,
                    "container": resolved_container,
                    "logs": redact_text(&text),
                }))?
            );
        }
        _ => {
            print!("{text}");
            if !text.is_empty() && !text.ends_with('\n') {
                println!();
            }
            if truncated && !cli.quiet {
                eprintln!("note: output truncated ({omitted} bytes omitted)");
            }
        }
    }
    Ok(0)
}

async fn run_events(cli: &Cli, args: EventsArgs) -> Result<i32, CoreError> {
    let (session, catalog) = open_session(cli).await?;
    let mut events = list_events(
        &session,
        &catalog,
        &EventQuery {
            namespace: cli.namespace.clone(),
            all_namespaces: cli.all_namespaces,
            field_selector: None,
            warning_only: args.warning_only,
            limit: args.limit,
        },
    )
    .await?;

    if let Some(target) = args.r#for.as_deref() {
        let (kind, name) = match target.split_once('/') {
            Some((kind, name)) => {
                let kind = catalog
                    .resolve(kind)
                    .map(|desc| desc.kind)
                    .unwrap_or_else(|_| kind.to_string());
                (Some(kind), name.to_string())
            }
            None => (None, target.to_string()),
        };
        events = events_for_object(&events, kind.as_deref(), &name, None)
            .into_iter()
            .cloned()
            .collect();
    }

    if args.watch || args.watch_only {
        let mut seq = 0u64;
        let mut seen: std::collections::HashMap<String, (String, Value)> =
            std::collections::HashMap::new();
        let watch_events = args.output_watch_events;
        let for_kind_name: Option<(Option<String>, String)> =
            args.r#for
                .as_deref()
                .map(|target| match target.split_once('/') {
                    Some((kind, name)) => {
                        let kind = catalog
                            .resolve(kind)
                            .map(|desc| desc.kind)
                            .unwrap_or_else(|_| kind.to_string());
                        (Some(kind), name.to_string())
                    }
                    None => (None, target.to_string()),
                });
        let emit = |seq: &mut u64, typ: &str, value: &Value| {
            *seq += 1;
            let ts = Utc::now().to_rfc3339();
            let _ = watch_events;
            println!(
                "{}",
                json!({"type": typ, "seq": *seq, "ts": ts, "object": value})
            );
            let _ = std::io::stdout().flush();
        };
        let key_of = |value: &Value| -> String {
            value
                .get("metadata")
                .and_then(|m| m.get("uid"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "{}/{}",
                        value
                            .get("metadata")
                            .and_then(|m| m.get("namespace"))
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        value
                            .get("metadata")
                            .and_then(|m| m.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                    )
                })
        };
        let rv_of = |value: &Value| -> String {
            value
                .get("metadata")
                .and_then(|m| m.get("resourceVersion"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if !args.watch_only {
            for event in &events {
                let key = key_of(event);
                seen.insert(key, (rv_of(event), event.clone()));
                emit(&mut seq, "ADDED", event);
            }
        }
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => return Ok(0),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
            let fetched = list_events(
                &session,
                &catalog,
                &EventQuery {
                    namespace: cli.namespace.clone(),
                    all_namespaces: cli.all_namespaces,
                    field_selector: None,
                    warning_only: args.warning_only,
                    limit: args.limit,
                },
            )
            .await?;
            let fetched: Vec<Value> = fetched
                .into_iter()
                .filter(|event| {
                    let Some((kind, name)) = for_kind_name.as_ref() else {
                        return true;
                    };
                    events_for_object(std::slice::from_ref(event), kind.as_deref(), name, None)
                        .into_iter()
                        .next()
                        .is_some()
                })
                .collect();
            let mut current_keys = std::collections::HashSet::new();
            for event in fetched {
                let key = key_of(&event);
                current_keys.insert(key.clone());
                let rv = rv_of(&event);
                match seen.get(&key) {
                    Some((old_rv, _)) if old_rv == &rv => {}
                    Some(_) => {
                        seen.insert(key, (rv, event.clone()));
                        emit(&mut seq, "MODIFIED", &event);
                    }
                    None => {
                        seen.insert(key, (rv, event.clone()));
                        emit(&mut seq, "ADDED", &event);
                    }
                }
            }
            let deleted: Vec<String> = seen
                .keys()
                .filter(|key| !current_keys.contains(*key))
                .cloned()
                .collect();
            for key in deleted {
                if let Some((_, old)) = seen.remove(&key) {
                    emit(&mut seq, "DELETED", &old);
                }
            }
        }
    }

    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json => print_json(&json_list(&events))?,
        OutputFormat::Yaml => print_yaml(&json_list(&events))?,
        OutputFormat::Ndjson => {
            for event in &events {
                println!("{}", serde_json::to_string(event)?);
            }
        }
        OutputFormat::Name => {
            for event in &events {
                let summary = summarize_resource(event, Utc::now());
                println!("event/{}", summary.name);
            }
        }
        OutputFormat::Table | OutputFormat::Wide => {
            let now = Utc::now();
            let summaries: Vec<ResourceSummary> = events
                .iter()
                .map(|event| summarize_resource(event, now))
                .collect();
            print!(
                "{}",
                summary_table(
                    &summaries,
                    "Event",
                    true,
                    cli.all_namespaces || summary_has_multiple_namespaces(&summaries),
                    format == OutputFormat::Wide,
                )
            );
        }
    }
    Ok(0)
}

fn summary_has_multiple_namespaces(summaries: &[ResourceSummary]) -> bool {
    let mut namespaces: BTreeSet<&str> = BTreeSet::new();
    for summary in summaries {
        if let Some(namespace) = summary.namespace.as_deref() {
            namespaces.insert(namespace);
            if namespaces.len() > 1 {
                return true;
            }
        }
    }
    false
}

async fn run_top(cli: &Cli, command: TopCommand) -> Result<i32, CoreError> {
    let (session, _catalog) = open_session(cli).await?;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        TopCommand::Node { name } => {
            let mut nodes = top_nodes(&session).await?;
            if let Some(name) = name {
                nodes.retain(|node| node.name == name);
            }
            match format {
                OutputFormat::Json => {
                    let envelope = Envelope::new(
                        serde_json::json!({"items": nodes}),
                        Some(session.identity()),
                    )?;
                    print_json(&envelope)?;
                }
                OutputFormat::Yaml => {
                    let envelope = Envelope::new(
                        serde_json::json!({"items": nodes}),
                        Some(session.identity()),
                    )?;
                    print_yaml(&envelope)?;
                }
                _ => {
                    let headers: Vec<String> = ["NAME", "CPU(cores)", "MEMORY(bytes)"]
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    let rows: Vec<Vec<String>> = nodes
                        .iter()
                        .map(|node| {
                            vec![
                                node.name.clone(),
                                format_cpu_millicores(node.cpu_millicores),
                                format_memory_mib(node.memory_bytes),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
        }
        TopCommand::Pod { name } => {
            let mut pods = top_pods(&session, cli.namespace.as_deref(), cli.all_namespaces).await?;
            if let Some(name) = name {
                pods.retain(|pod| pod.name == name);
            }
            match format {
                OutputFormat::Json => {
                    let envelope = Envelope::new(
                        serde_json::json!({"items": pods}),
                        Some(session.identity()),
                    )?;
                    print_json(&envelope)?;
                }
                OutputFormat::Yaml => {
                    let envelope = Envelope::new(
                        serde_json::json!({"items": pods}),
                        Some(session.identity()),
                    )?;
                    print_yaml(&envelope)?;
                }
                _ => {
                    let mut headers: Vec<String> = ["NAME", "CPU(cores)", "MEMORY(bytes)"]
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    if cli.all_namespaces {
                        headers.insert(1, "NAMESPACE".to_string());
                    }
                    let rows: Vec<Vec<String>> = pods
                        .iter()
                        .map(|pod| {
                            let mut row = vec![pod.name.clone()];
                            if cli.all_namespaces {
                                row.push(pod.namespace.clone().unwrap_or_default());
                            }
                            row.push(format_cpu_millicores(pod.cpu_millicores));
                            row.push(format_memory_mib(pod.memory_bytes));
                            row
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
        }
    }
    Ok(0)
}

async fn run_auth(cli: &Cli, command: AuthCommand) -> Result<i32, CoreError> {
    match command {
        AuthCommand::CanI {
            verb,
            resource,
            name,
            subresource,
            group,
        } => {
            let options = connect_options(cli)?;
            let mut session = Session::connect(&options).await?;
            session.enrich_identity().await;
            // Discovery is optional here: restricted impersonated users may not
            // be allowed to list /apis while still being able to review access.
            let catalog = ResourceCatalog::discover(session.client()).await.ok();
            let request = CanIRequest {
                verb: verb.clone(),
                resource: resource.clone(),
                subresource,
                group,
                version: None,
                namespace: cli.namespace.clone(),
                name: name.clone(),
                all_namespaces: cli.all_namespaces,
            };
            let result = can_i(&session, catalog.as_ref(), &request).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Name)?;
            match format {
                OutputFormat::Json => {
                    let envelope = Envelope::new(&result, Some(session.identity()))?;
                    print_json(&envelope)?;
                }
                OutputFormat::Yaml => {
                    let envelope = Envelope::new(&result, Some(session.identity()))?;
                    print_yaml(&envelope)?;
                }
                _ => {
                    println!("{}", if result.allowed { "yes" } else { "no" });
                    if !cli.quiet {
                        if let Some(reason) = &result.reason {
                            eprintln!("reason: {reason}");
                        }
                        if let Some(error) = &result.evaluation_error {
                            eprintln!("evaluation error: {error}");
                        }
                    }
                }
            }
            Ok(if result.allowed { 0 } else { 1 })
        }
    }
}

async fn run_api_resources(cli: &Cli, args: ApiResourcesArgs) -> Result<i32, CoreError> {
    let (_session, catalog) = open_session(cli).await?;
    let mut resources = if let Some(search) = args.search.as_deref() {
        catalog.search(search)
    } else {
        catalog.resources.clone()
    };
    if args.namespaced {
        resources.retain(|resource| resource.namespaced);
    }
    if args.cluster_scoped {
        resources.retain(|resource| !resource.namespaced);
    }
    if let Some(verb) = args.verbs.as_deref() {
        resources.retain(|resource| resource.supports(verb));
    }
    if let Some(group) = args.api_group.as_deref() {
        resources.retain(|resource| resource.group == group);
    }
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(
                serde_json::json!({"resources": resources}),
                Some(_session.identity()),
            )?;
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(
                serde_json::json!({"resources": resources}),
                Some(_session.identity()),
            )?;
            print_yaml(&envelope)?;
        }
        _ => {
            let headers: Vec<String> = [
                "NAME",
                "SHORTNAMES",
                "APIVERSION",
                "NAMESPACED",
                "KIND",
                "VERBS",
            ]
            .into_iter()
            .map(str::to_string)
            .collect();
            let rows: Vec<Vec<String>> = resources
                .iter()
                .map(|resource| {
                    vec![
                        resource.plural.clone(),
                        resource.short_names.join(","),
                        resource.api_version.clone(),
                        resource.namespaced.to_string(),
                        resource.kind.clone(),
                        resource.verbs.join(","),
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows));
        }
    }
    Ok(0)
}

async fn run_api_versions(cli: &Cli) -> Result<i32, CoreError> {
    let (_session, catalog) = open_session(cli).await?;
    let versions: BTreeSet<String> = catalog
        .resources
        .iter()
        .map(|resource| resource.api_version.clone())
        .collect();
    let versions: Vec<String> = versions.into_iter().collect();
    let format = parse_output(cli.output.as_deref(), OutputFormat::Name)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(
                serde_json::json!({"versions": versions}),
                Some(_session.identity()),
            )?;
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(
                serde_json::json!({"versions": versions}),
                Some(_session.identity()),
            )?;
            print_yaml(&envelope)?;
        }
        _ => {
            for version in versions {
                println!("{version}");
            }
        }
    }
    Ok(0)
}

async fn run_explain(cli: &Cli, args: ExplainArgs) -> Result<i32, CoreError> {
    let (session, catalog) = open_session(cli).await?;
    let descriptor = catalog.resolve(&args.resource)?;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(&descriptor, Some(session.identity()))?;
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(&descriptor, Some(session.identity()))?;
            print_yaml(&envelope)?;
        }
        _ => {
            println!("KIND:       {}", descriptor.kind);
            println!("PLURAL:     {}", descriptor.plural);
            if !descriptor.short_names.is_empty() {
                println!("SHORTNAMES: {}", descriptor.short_names.join(", "));
            }
            println!("APIVERSION: {}", descriptor.api_version);
            println!("NAMESPACED: {}", descriptor.namespaced);
            println!("VERBS:      {}", descriptor.verbs.join(", "));
            println!();
            println!(
                "Note: this command exposes the API discovery descriptor. OpenAPI field documentation is not yet included."
            );
        }
    }
    Ok(0)
}

pub(crate) fn parse_target(
    resource: &str,
    name: Option<&str>,
) -> Result<(String, String), CoreError> {
    if let Some(name) = name {
        return Ok((resource.to_string(), name.to_string()));
    }
    match resource.split_once('/') {
        Some((kind, name)) if !kind.is_empty() && !name.is_empty() => {
            Ok((kind.to_string(), name.to_string()))
        }
        _ => Err(CoreError::InvalidArgument(
            "expected RESOURCE/NAME or RESOURCE NAME".to_string(),
        )),
    }
}

async fn run_diagnose(cli: &Cli, args: DiagnoseArgs) -> Result<i32, CoreError> {
    let (kind, name) = parse_target(&args.resource, args.name.as_deref())?;
    let (session, catalog) = open_session(cli).await?;
    let diagnosis = diagnose_workload(
        &session,
        &catalog,
        &kind,
        &name,
        cli.namespace.as_deref(),
        cli.all_namespaces,
    )
    .await?;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(&diagnosis, Some(session.identity()))?
                .coverage(serde_json::to_value(&diagnosis.coverage)?);
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(&diagnosis, Some(session.identity()))?
                .coverage(serde_json::to_value(&diagnosis.coverage)?);
            print_yaml(&envelope)?;
        }
        _ => {
            println!(
                "Diagnosis: {}/{} (context {})",
                diagnosis.kind, diagnosis.name, diagnosis.context.context
            );
            if let Some(namespace) = &diagnosis.namespace {
                println!("Namespace: {namespace}");
            }
            println!();
            for finding in &diagnosis.findings {
                println!(
                    "[{}] {}: {}",
                    finding.severity, finding.code, finding.message
                );
            }
            if !diagnosis.pods.is_empty() {
                println!("\nPods:");
                print!(
                    "{}",
                    summary_table(&diagnosis.pods, "Pod", true, true, false)
                );
            }
            if !diagnosis.events.is_empty() {
                println!("\nEvents:");
                let events: Vec<ResourceSummary> =
                    diagnosis.events.iter().take(15).cloned().collect();
                print!("{}", summary_table(&events, "Event", true, true, false));
            }
            if let Some(excerpt) = &diagnosis.logs_excerpt {
                println!(
                    "\nLog excerpt ({}):",
                    diagnosis.logs_pod.as_deref().unwrap_or("pod")
                );
                println!("{excerpt}");
            }
            if !diagnosis.next.is_empty() {
                println!("\nNext:");
                for command in &diagnosis.next {
                    println!("  {command}");
                }
            }
        }
    }
    Ok(0)
}

async fn run_info(cli: &Cli) -> Result<i32, CoreError> {
    let options = connect_options(cli)?;
    let mut session = Session::connect(&options).await?;
    session.enrich_identity().await;
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(
                serde_json::json!({
                    "client": {"name": "freelens", "version": VERSION},
                    "context": session.identity(),
                }),
                Some(session.identity()),
            )?;
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(
                serde_json::json!({
                    "client": {"name": "freelens", "version": VERSION},
                    "context": session.identity(),
                }),
                Some(session.identity()),
            )?;
            print_yaml(&envelope)?;
        }
        _ => {
            let identity = session.identity();
            println!("client:          freelens {VERSION}");
            println!("context:         {}", identity.context);
            println!("cluster:         {}", identity.cluster);
            println!("server:          {}", identity.server);
            println!(
                "user:            {}",
                identity.user.as_deref().unwrap_or("<none>")
            );
            println!("namespace:       {}", identity.namespace);
            if let Some(version) = &identity.server_version {
                println!("server_version:  {version}");
            }
            if let Some(uid) = &identity.cluster_uid {
                println!("cluster_uid:     {uid}");
            }
        }
    }
    Ok(0)
}

async fn run_version(cli: &Cli) -> Result<i32, CoreError> {
    let format = parse_output(cli.output.as_deref(), OutputFormat::Name)?;
    match format {
        OutputFormat::Json => {
            let envelope = Envelope::new(
                serde_json::json!({"clientVersion": VERSION, "client": "freelens"}),
                None,
            )?;
            print_json(&envelope)?;
        }
        OutputFormat::Yaml => {
            let envelope = Envelope::new(
                serde_json::json!({"clientVersion": VERSION, "client": "freelens"}),
                None,
            )?;
            print_yaml(&envelope)?;
        }
        _ => println!("freelens {VERSION}"),
    }
    Ok(0)
}

/// Count resource kinds and list stale group versions from the same responses.
/// `ResourceCatalog` drops freshness, so doctor reads aggregated discovery itself.
async fn discover_with_freshness(client: &kube::Client) -> Result<(usize, Vec<String>), CoreError> {
    let core = client.list_core_api_versions_aggregated().await;
    let named = client.list_api_groups_aggregated().await;
    if let (Ok(core), Ok(named)) = (core, named)
        && !core.items.is_empty()
    {
        let mut kinds = 0;
        let mut stale = Vec::new();
        for group in core.items.into_iter().chain(named.items) {
            // The first version is the preferred one.
            kinds += group.versions.first().map_or(0, |v| v.resources.len());
            let name = group.metadata.and_then(|m| m.name).unwrap_or_default();
            for version in group.versions {
                if version.freshness.as_deref() == Some("Stale") {
                    let version = version.version.unwrap_or_default();
                    stale.push(if name.is_empty() {
                        version
                    } else {
                        format!("{name}/{version}")
                    });
                }
            }
        }
        return Ok((kinds, stale));
    }
    // Servers without aggregated discovery reject the request or answer with a
    // plain list, which parses as no groups. Per-group reads carry no freshness.
    let discovery = kube::discovery::Discovery::new(client.clone())
        .run()
        .await?;
    let kinds = discovery
        .groups()
        .map(|group| group.recommended_resources().len())
        .sum();
    Ok((kinds, Vec::new()))
}

async fn run_doctor(cli: &Cli) -> Result<i32, CoreError> {
    let mut checks: Vec<serde_json::Value> = Vec::new();
    let mut exit_code = 0;
    let mut warnings: Vec<String> = Vec::new();

    let kubeconfig_result = load_kubeconfig(cli.kubeconfig.as_deref());
    match &kubeconfig_result {
        Ok(kubeconfig) => {
            let contexts = list_contexts(kubeconfig);
            let current = kubeconfig
                .current_context
                .clone()
                .unwrap_or_else(|| "<none>".to_string());
            checks.push(serde_json::json!({
                "check": "kubeconfig",
                "status": "ok",
                "detail": format!("{} contexts, current-context={current}", contexts.len()),
            }));
            if kubeconfig.current_context.is_none() && cli.context.is_none() {
                warnings.push("no current-context set in kubeconfig".to_string());
            }
        }
        Err(err) => {
            exit_code = err.exit_code();
            checks.push(serde_json::json!({
                "check": "kubeconfig",
                "status": "fail",
                "detail": err.to_string(),
            }));
        }
    }

    if kubeconfig_result.is_ok() {
        let options = connect_options(cli)?;
        // Building a client sends no request, so probe the API before reporting success.
        let connected = match Session::connect(&options).await {
            Ok(session) => {
                let version = session.server_version().await;
                // RBAC may hide /version from a working but restricted user.
                let forbidden = matches!(
                    &version,
                    Err(CoreError::Kube(kube::Error::Api(status))) if status.code == 403
                );
                match version {
                    Err(err) if !forbidden => Err(err),
                    version => Ok((session, version)),
                }
            }
            Err(err) => Err(err),
        };
        match connected {
            Ok((session, version)) => {
                let identity = session.identity();
                checks.push(serde_json::json!({
                    "check": "connect",
                    "status": "ok",
                    "detail": format!("context={} server={}", identity.context, identity.server),
                }));
                let (status, detail) = match version {
                    Ok(version) => ("ok", version),
                    Err(err) => ("warn", err.to_string()),
                };
                checks.push(serde_json::json!({
                    "check": "apiserver",
                    "status": status,
                    "detail": detail,
                }));
                match discover_with_freshness(session.client()).await {
                    Ok((kinds, stale)) => {
                        checks.push(serde_json::json!({
                            "check": "discovery",
                            "status": if stale.is_empty() { "ok" } else { "warn" },
                            "detail": format!("{kinds} resource kinds"),
                        }));
                        if !stale.is_empty() {
                            warnings.push(format!("discovery is stale for: {}", stale.join(", ")));
                        }
                        match top_nodes(&session).await {
                            Ok(nodes) => {
                                checks.push(serde_json::json!({
                                    "check": "metrics",
                                    "status": "ok",
                                    "detail": format!("{} node metrics", nodes.len()),
                                }));
                            }
                            Err(err) => {
                                checks.push(serde_json::json!({
                                    "check": "metrics",
                                    "status": "warn",
                                    "detail": err.to_string(),
                                }));
                            }
                        }
                    }
                    Err(err) => {
                        checks.push(serde_json::json!({
                            "check": "discovery",
                            "status": "warn",
                            "detail": err.to_string(),
                        }));
                        warnings.push(format!("discovery failed: {err}"));
                    }
                }
            }
            Err(err) => {
                exit_code = err.exit_code();
                checks.push(serde_json::json!({
                    "check": "connect",
                    "status": "fail",
                    "detail": err.to_string(),
                }));
            }
        }
    }

    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let ok = exit_code == 0;
            let mut envelope =
                Envelope::new(serde_json::json!({"ok": ok, "checks": checks}), None)?
                    .with_warnings(warnings);
            envelope.ok = ok;
            print_envelope(&envelope, format)?;
        }
        _ => {
            let headers: Vec<String> = ["CHECK", "STATUS", "DETAIL"]
                .into_iter()
                .map(str::to_string)
                .collect();
            let rows: Vec<Vec<String>> = checks
                .iter()
                .map(|check| {
                    vec![
                        check
                            .get("check")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        check
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        check
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ]
                })
                .collect();
            print!("{}", render_table(&headers, &rows));
            for warning in &warnings {
                if !cli.quiet {
                    eprintln!("warning: {warning}");
                }
            }
        }
    }
    Ok(exit_code)
}

fn run_agent(command: AgentCommand) -> Result<i32, CoreError> {
    let (args, action) = match command {
        AgentCommand::Install(args) => (args, "install"),
        AgentCommand::Uninstall(args) => (args, "uninstall"),
        AgentCommand::Status(args) => (args, "status"),
    };
    let agent: freelens_agent_install::AgentKind =
        args.agent
            .parse()
            .map_err(|err: freelens_agent_install::InstallError| {
                CoreError::InvalidArgument(err.to_string())
            })?;
    let binary_path = std::env::current_exe()?;
    let request = freelens_agent_install::InstallRequest {
        agent,
        profile: args.profile.clone(),
        binary_path,
        dry_run: !args.apply,
        apply: args.apply,
        force: args.force,
        home_dir: None,
        path_env: None,
    };
    let report = match action {
        "install" => freelens_agent_install::install(&request),
        "uninstall" => freelens_agent_install::uninstall(&request),
        _ => freelens_agent_install::status(&request),
    }
    .map_err(|err| match err {
        freelens_agent_install::InstallError::MissingProfile
        | freelens_agent_install::InstallError::InvalidProfile(_) => {
            CoreError::InvalidArgument(err.to_string())
        }
        _ => CoreError::Other(err.to_string()),
    })?;
    if args.json {
        print_json(&report)?;
    } else {
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(0)
}
