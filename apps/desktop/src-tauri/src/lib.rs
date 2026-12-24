//! Freelens Rust desktop library: Tauri 2 wiring around `freelens-core`.
//!
//! Commands live in [`commands`] so the Tauri command macros expand inside a
//! submodule instead of colliding at the crate root.

use tauri::Manager;

mod commands;

/// Select the process-wide rustls provider. Dependencies enable both `ring` and
/// `aws-lc-rs`, so rustls cannot choose one and the first TLS client would panic.
pub fn install_tls_provider() {
    // An error only means a provider is already installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Build and run the Tauri application.
pub fn run() {
    install_tls_provider();
    // The desktop app is a GUI process; keep kube-rs exec credential plugins
    // from flashing console windows on Windows. Browser-based SSO prompts and
    // the plugin's own stderr/stdout capture still work.
    #[cfg(windows)]
    unsafe {
        std::env::set_var("KUBE_RS_UNSTABLE_CREATE_NO_WINDOW", "1");
    }
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let bridge = commands::init_bridge(app.handle());
            app.manage(bridge);
            app.manage(commands::update::UpdateDownloads::default());
            commands::init_sessions(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_contexts,
            commands::cluster_overview,
            commands::list_resources,
            commands::list_resource_kinds,
            commands::get_resource,
            commands::get_logs,
            commands::list_events,
            commands::diagnose_workload,
            commands::list_helm_releases,
            commands::plan_change,
            commands::plan_apply_yaml,
            commands::approve_plan,
            commands::deny_plan,
            commands::execute_plan,
            commands::list_plans,
            commands::audit_tail,
            commands::top_pods,
            commands::top_nodes,
            commands::bridge_status,
            commands::gitops_status,
            commands::gateway_status,
            commands::security_summary,
            commands::cost_estimate,
            commands::extension_list,
            commands::extension_install,
            commands::extension_remove,
            commands::extension_set_enabled,
            commands::extension_read_ui,
            commands::extension_broker,
            commands::plugin_list,
            commands::plugin_run,
            commands::preferences::preferences_get,
            commands::preferences::preferences_set,
            commands::themes::themes_list,
            commands::themes::theme_save,
            commands::themes::theme_delete,
            commands::watch::watch_start,
            commands::watch::watch_stop,
            commands::logs_stream::logs_stream_start,
            commands::logs_stream::logs_stream_stop,
            commands::node_debug::node_debug_plan,
            commands::node_debug::node_debug_ready,
            commands::node_debug::node_debug_cleanup,
            commands::terminal::terminal_create,
            commands::terminal::terminal_write,
            commands::terminal::terminal_resize,
            commands::terminal::terminal_close,
            commands::port_forward::port_forward_start,
            commands::port_forward::port_forward_stop,
            commands::port_forward::port_forward_list,
            commands::helm_ext::helm_repos_list,
            commands::helm_ext::helm_repo_add,
            commands::helm_ext::helm_repo_remove,
            commands::helm_ext::helm_charts_search,
            commands::helm_ext::helm_history,
            commands::helm_ext::helm_manifest,
            commands::helm_ext::helm_values,
            commands::helm_ext::helm_template,
            commands::templates::templates_list,
            commands::templates::template_save,
            commands::templates::template_delete,
            commands::assistant::assistant_context,
            commands::assistant::assistant_cluster_context,
            commands::assistant_llm::assistant_set_llm_key,
            commands::assistant_llm::assistant_validate_endpoint,
            commands::assistant_llm::assistant_llm_key_status,
            commands::assistant_llm::assistant_llm_prepare,
            commands::assistant_llm::assistant_llm_send,
            commands::assistant_llm::assistant_llm_test,
            commands::kubeconfig_saved::kubeconfig_add,
            commands::kubeconfig_saved::kubeconfig_saved_list,
            commands::kubeconfig_saved::kubeconfig_remove,
            commands::kubeconfig_saved::kubeconfig_notices,
            commands::marketplace::marketplace_catalog,
            commands::marketplace::marketplace_install,
            commands::marketplace::extension_verify,
            commands::update::update_check,
            commands::update::update_download,
            commands::update::update_install,
            commands::update::update_restart,
            commands::interface::set_interface_zoom,
            commands::clear_cluster_sessions,
            commands::app_version,
        ]);
    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("freelens-desktop: fatal error: {err}");
            std::process::exit(1);
        }
    };
    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            commands::shutdown_bridge(app_handle);
            commands::shutdown_sessions(app_handle);
        }
    });
}
