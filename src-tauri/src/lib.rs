mod cdp;
mod browser;
mod browser_copy;
mod browser_dialog;
mod browser_focus;
mod browser_tools;
mod browser_pane;
mod agent_tasks;
mod skills;
mod agent_mcp;
mod ai;
mod automations;
mod brew;
mod codex_install;
mod history;
mod i18n;
mod migrate;
mod monitor;
mod providers;
mod proxmox;
mod sftp;
mod info;
mod jira;
mod board_mcp;
mod approval;
mod mcp;
mod pty;
mod remote;
mod secrets;
mod ssh;
mod transcripts;
mod util;

use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(pty::PtyState::default())
        .manage(info::SysState::default())
        .manage(mcp::McpState::default())
        .manage(board_mcp::BoardMcpState::default())
        .manage(brew::BrewState::default())
        .manage(browser::BrowserState::default())
        .setup(|app| {
            // Data from the pre-rename identifier must be in place before the WebView opens.
            migrate::run(app.handle());
            let main = app.config().app.windows.first().cloned().ok_or("no window in tauri.conf.json")?;
            // The window starts hidden: it is transparent, so until the page paints only the traffic
            // lights would show. The page shows it after its first frame; this is the fallback if it can't.
            let win = tauri::WebviewWindowBuilder::from_config(app.handle(), &main)?.build()?;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(4));
                if !win.is_visible().unwrap_or(true) {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            });
            let events = app.handle().clone();
            app.state::<browser::BrowserState>().set_sink(std::sync::Arc::new(move |name, payload| {
                let _ = events.emit(name, payload);
            }));
            mcp::init(app.handle());
            board_mcp::init(app.handle());
            automations::init(app.handle());
            monitor::init(app.handle());
            codex_install::init(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            i18n::app_set_lang,
            agent_tasks::agent_tasks_list,
            agent_tasks::agent_task_add,
            agent_tasks::agent_task_cancel,
            agent_tasks::agent_task_retry,
            agent_tasks::agent_tasks_remove,
            skills::skills_list,
            skills::skill_read,
            skills::skill_save,
            skills::skill_delete,
            skills::skill_import,
            skills::skills_discover,
            skills::agents_home_get,
            skills::agents_home_set,
            skills::agent_workspace,
            skills::agent_attach_save,
            agent_mcp::agent_mcp_list,
            agent_mcp::agent_mcp_save,
            agent_mcp::agent_mcp_delete,
            providers::provider_runtimes,
            providers::providers_settings,
            providers::providers_set_settings,
            providers::agent_ask_get,
            providers::agent_ask_set,
            providers::providers_list,
            providers::provider_add,
            providers::provider_rename,
            providers::provider_remove,
            providers::provider_login_command,
            codex_install::codex_install_status,
            codex_install::codex_install_run,
            codex_install::codex_install_remove,
            providers::agent_run,
            providers::agent_cancel,
            pty::pty_spawn,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            pty::pty_cwd,
            pty::pty_set_active,
            pty::shell_name,
            info::system_stats,
            info::docker_containers,
            info::docker_action,
            info::listening_ports,
            info::git_status,
            info::ssh_hosts,
            info::home_dir,
            info::app_info,
            info::default_projects,
            info::tcp_check,
            ssh::ssh_conns_get,
            ssh::ssh_conns_set,
            mcp::mcp_status,
            mcp::mcp_configure,
            brew::brew_status,
            brew::brew_installed,
            brew::brew_search,
            brew::brew_lookup,
            secrets::secret_set,
            secrets::secret_has,
            secrets::secret_delete,
            secrets::vault_unlock,
            secrets::vault_list,
            secrets::vault_save,
            secrets::vault_delete,
            remote::remote_exec,
            ai::ai_status,
            ai::ai_set_model,
            ai::ai_set_provider,
            ai::ai_models,
            ai::ai_exec,
            ai::ai_chat,
            ai::ai_cancel,
            ai::ai_suggest,
            history::history_search,
            history::history_clear,
            automations::automations_get,
            automations::automations_set,
            automations::automation_run,
            automations::automation_run_thread,
            automations::automation_reset_chat_runs,
            automations::automation_cancel,
            automations::automation_test,
            automations::automation_runs,
            sftp::sftp_home,
            sftp::sftp_list,
            sftp::sftp_mkdir,
            sftp::sftp_rename,
            sftp::sftp_delete,
            sftp::sftp_download,
            sftp::sftp_upload,
            sftp::sftp_read_text,
            sftp::sftp_write_text,
            monitor::monitor_config_get,
            monitor::monitor_config_set,
            monitor::monitor_snapshot,
            monitor::monitor_refresh,
            board_mcp::board_tool_reply,
            board_mcp::approval_reply,
            board_mcp::approval_reset,
            board_mcp::browser_handoff_done,
            browser_copy::browser_copy,
            browser_dialog::browser_dialog_answer,
            browser_dialog::browser_dialogs,
            browser_pane::browser_open,
            browser_pane::browser_watch,
            browser_pane::browser_frame_done,
            browser_pane::browser_input,
            browser_pane::browser_control,
            browser_pane::browser_go,
            browser_pane::browser_clear_data,
            transcripts::browser_screenshots_remove,
            browser_pane::browser_close,
            browser_pane::browser_info,
            browser_pane::browser_tabs,
            board_mcp::team_reply,
            board_mcp::team_reset,
            approval::agent_audit_read,
            jira::jira_token_set,
            jira::jira_token_has,
            jira::jira_test,
            jira::jira_issues,
            jira::jira_move,
            jira::jira_create,
            proxmox::proxmox_clusters,
            proxmox::proxmox_cluster_save,
            proxmox::proxmox_cluster_delete,
            proxmox::proxmox_test,
            proxmox::proxmox_overview,
            proxmox::proxmox_guest_action,
            proxmox::proxmox_snapshots,
            proxmox::proxmox_snapshot_create,
            proxmox::proxmox_snapshot_rollback,
            proxmox::proxmox_snapshot_delete,
            proxmox::proxmox_backup,
            proxmox::proxmox_tasks,
            proxmox::proxmox_task_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                browser::shutdown(app);
            }
        });
}
