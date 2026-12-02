//! Remote Workspaces (SSH, WSL, Docker / Dev Containers) and Port Forwarding (**PORTS** panel),
//! ported from `reference/vscode/src/vs/workbench/contrib/remote/browser/remoteIndicator.ts`,
//! `tunnelView.ts`, and `src/vs/workbench/services/remote/common/tunnelModel.ts`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{ClipboardItem, Context, MouseButton, SharedString, div, prelude::*, px};
use sabicode_core::workspace::WorkspaceFolder;
use sabicode_remote::{
    ContainerInfo, PortOrigin, PortVisibility, RemoteAuthority, SshTarget, TunnelManager,
    container_terminal_launch, detect_ports_in_text, discover_running_containers,
    discover_wsl_distros, find_devcontainer_config, load_user_ssh_hosts, parse_port_forward_spec,
    parse_ssh_target_input, probe_local_listening_ports, ssh_terminal_launch,
    sync_container_dir_to_local, sync_ssh_dir_to_local, write_container_file, write_ssh_file,
    wsl_home_dir, wsl_terminal_launch, wsl_unc_path,
};
use sabicode_terminal::CustomLaunch;

use crate::palette::tca;
use crate::status_pickers::{PickerItem, PickerKind};
use crate::{InputFocus, PanelTab, SabiWorkbench, codicon, codicons, webview_view};

/// Workbench state for Remote connections and the **PORTS** forwarding table.
pub(crate) struct RemoteState {
    pub authority: RemoteAuthority,
    pub tunnels: TunnelManager,
    pub port_input: String,
    pub port_input_open: bool,
    pub auto_forward: bool,
    pub last_terminal_scan: Instant,
    pub last_terminal_snapshot: String,
    pub connecting: bool,
    /// Saved local workspace root + folders so `Close Remote Connection` returns cleanly.
    pub local_workspace_backup: Option<(PathBuf, Vec<WorkspaceFolder>, Option<PathBuf>)>,
    /// Running containers cached when opening the container picker.
    pub cached_containers: Vec<ContainerInfo>,
    /// Ports the user stopped: terminal output that still shows them does not forward them again.
    pub dismissed_ports: std::collections::HashSet<u16>,
    pub write_back: RemoteWriteBack,
}

enum WriteBackTarget {
    Ssh(SshTarget),
    Container(String),
}

struct WriteBackJob {
    key: String,
    target: WriteBackTarget,
    remote_path: String,
    bytes: Vec<u8>,
}

/// Writes saved mirror files back to the SSH host or container on one worker thread, in save order. A queued
/// save of a file is skipped when a newer save of the same file is behind it; failures are kept for the status bar.
#[derive(Default)]
pub(crate) struct RemoteWriteBack {
    tx: Option<std::sync::mpsc::Sender<WriteBackJob>>,
    errors: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl RemoteWriteBack {
    fn push(&mut self, job: WriteBackJob) {
        let job = match &self.tx {
            None => job,
            Some(tx) => match tx.send(job) {
                Ok(()) => return,
                Err(std::sync::mpsc::SendError(job)) => job,
            },
        };
        let (tx, rx) = std::sync::mpsc::channel::<WriteBackJob>();
        let errors = std::sync::Arc::clone(&self.errors);
        std::thread::spawn(move || {
            let mut pending = std::collections::VecDeque::new();
            loop {
                if pending.is_empty() {
                    match rx.recv() {
                        Ok(j) => pending.push_back(j),
                        Err(_) => return,
                    }
                }
                pending.extend(rx.try_iter());
                let Some(job) = pending.pop_front() else { continue };
                if pending.iter().any(|n: &WriteBackJob| n.key == job.key) {
                    continue;
                }
                let res = match &job.target {
                    WriteBackTarget::Ssh(t) => write_ssh_file(t, &job.remote_path, &job.bytes),
                    WriteBackTarget::Container(id) => write_container_file(id, &job.remote_path, &job.bytes),
                };
                if let Err(e) = res
                    && let Ok(mut list) = errors.lock()
                {
                    let detail = if e.is_empty() { String::new() } else { format!(": {e}") };
                    list.push(format!("Could not save {} to the remote{detail}", job.remote_path));
                }
            }
        });
        let _ = tx.send(job);
        self.tx = Some(tx);
    }

    fn take_error(&self) -> Option<String> {
        let mut list = self.errors.lock().ok()?;
        let last = list.pop();
        list.clear();
        last
    }
}

impl Default for RemoteState {
    fn default() -> Self {
        Self {
            authority: RemoteAuthority::Local,
            tunnels: TunnelManager::new(),
            port_input: String::new(),
            port_input_open: false,
            auto_forward: true,
            last_terminal_scan: Instant::now(),
            last_terminal_snapshot: String::new(),
            connecting: false,
            local_workspace_backup: None,
            cached_containers: Vec::new(),
            dismissed_ports: Default::default(),
            write_back: RemoteWriteBack::default(),
        }
    }
}

impl SabiWorkbench {
    /// Opens the VS Code Remote Indicator Quick Pick (`remoteIndicator.ts`).
    pub(crate) fn open_remote_menu(&mut self) {
        let mut items = vec![
            PickerItem {
                id: "ssh".into(),
                label: "Connect to Host... (Remote - SSH)".into(),
                description: "Open a folder over OpenSSH (~/.ssh/config or user@host)".into(),
                active: matches!(self.remote.authority, RemoteAuthority::Ssh { .. }),
            },
            PickerItem {
                id: "wsl".into(),
                label: "Connect to WSL...".into(),
                description: if cfg!(windows) {
                    "Open a Windows Subsystem for Linux distribution natively via UNC".into()
                } else {
                    "Available on Windows with WSL".into()
                },
                active: matches!(self.remote.authority, RemoteAuthority::Wsl { .. }),
            },
            PickerItem {
                id: "container".into(),
                label: "Attach to Running Container... (Docker)".into(),
                description: "Browse files, spawn shell, and forward published ports".into(),
                active: matches!(self.remote.authority, RemoteAuthority::Container { .. }),
            },
            PickerItem {
                id: "devcontainer".into(),
                label: "Reopen Folder in Container (.devcontainer)".into(),
                description: "Read .devcontainer/devcontainer.json and configure forwarded ports".into(),
                active: false,
            },
            PickerItem {
                id: "forward_port".into(),
                label: "Forward a Port...".into(),
                description: "Open the PORTS panel to forward a local or remote port".into(),
                active: false,
            },
        ];
        if self.remote.authority.is_remote() {
            let current = self
                .remote
                .authority
                .status_bar_label()
                .unwrap_or_else(|| "Remote".into());
            items.push(PickerItem {
                id: "close_remote".into(),
                label: "Close Remote Connection".into(),
                description: format!("Disconnect from {current} and restore local workspace"),
                active: false,
            });
        }
        self.open_picker(
            PickerKind::RemoteMenu,
            "Select an option to open a Remote Window",
            items,
            None,
        );
    }

    /// Handles a choice from `PickerKind::RemoteMenu`.
    pub(crate) fn accept_remote_menu_pick(&mut self, id: &str, cx: &mut Context<Self>) {
        match id {
            "ssh" => self.open_ssh_host_picker(),
            "wsl" => self.open_wsl_distro_picker(cx),
            "container" => self.open_container_picker(cx),
            "devcontainer" => self.reopen_in_devcontainer(cx),
            "forward_port" => self.open_forward_port_input(),
            "close_remote" => self.close_remote_connection(),
            _ => {}
        }
    }

    fn open_ssh_host_picker(&mut self) {
        let hosts = load_user_ssh_hosts();
        let items: Vec<PickerItem> = hosts
            .into_iter()
            .map(|h| {
                let mut desc = Vec::new();
                if let Some(u) = &h.user {
                    desc.push(format!("{u}@{}", h.hostname.as_deref().unwrap_or(&h.alias)));
                } else if let Some(hn) = &h.hostname {
                    desc.push(hn.clone());
                }
                if let Some(p) = h.port {
                    desc.push(format!("port {p}"));
                }
                if let Some(pj) = &h.proxy_jump {
                    desc.push(format!("via {pj}"));
                }
                PickerItem {
                    id: h.alias.clone(),
                    label: h.alias,
                    description: desc.join(" · "),
                    active: false,
                }
            })
            .collect();
        self.open_picker(
            PickerKind::RemoteSshHost,
            "Select SSH Host or type user@host[:/remote/path]",
            items,
            Some("Connect via SSH".into()),
        );
    }

    fn open_wsl_distro_picker(&mut self, cx: &mut Context<Self>) {
        if !cfg!(windows) {
            self.status_message = "WSL is only available on Windows.".into();
            return;
        }
        self.status_message = "Discovering WSL distributions...".into();
        cx.spawn(async move |this, cx| {
            let distros = cx
                .background_executor()
                .spawn(async move { discover_wsl_distros() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if distros.is_empty() {
                    wb.status_message = "No WSL distributions found (`wsl.exe -l -v`).".into();
                } else {
                    let items = distros
                        .into_iter()
                        .map(|d| PickerItem {
                            id: d.name.clone(),
                            label: d.name,
                            description: format!(
                                "WSL {} · {}{}",
                                d.version,
                                d.state,
                                if d.is_default { " (Default)" } else { "" }
                            ),
                            active: d.is_default,
                        })
                        .collect();
                    wb.open_picker(
                        PickerKind::RemoteWslDistro,
                        "Select a WSL Distribution to Connect",
                        items,
                        None,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_container_picker(&mut self, cx: &mut Context<Self>) {
        self.status_message = "Discovering running Docker containers...".into();
        cx.spawn(async move |this, cx| {
            let containers = cx
                .background_executor()
                .spawn(async move { discover_running_containers() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if containers.is_empty() {
                    wb.status_message =
                        "No running Docker containers found (is Docker running?).".into();
                } else {
                    let items: Vec<PickerItem> = containers
                        .iter()
                        .map(|c| {
                            let ports_str = if c.published_ports.is_empty() {
                                String::new()
                            } else {
                                let list: Vec<String> = c
                                    .published_ports
                                    .iter()
                                    .map(|(h, cp)| format!("{h}->{cp}"))
                                    .collect();
                                format!(" · ports {}", list.join(", "))
                            };
                            PickerItem {
                                id: c.id.clone(),
                                label: c.name.clone(),
                                description: format!("{} · {}{}", c.image, c.status, ports_str),
                                active: false,
                            }
                        })
                        .collect();
                    wb.remote.cached_containers = containers;
                    wb.open_picker(
                        PickerKind::RemoteContainer,
                        "Select a Running Container to Attach",
                        items,
                        None,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn backup_local_workspace_if_needed(&mut self) {
        if self.remote.local_workspace_backup.is_none() && !self.remote.authority.is_remote() {
            self.remote.local_workspace_backup = Some((
                self.workspace_root.clone(),
                self.workspace_folders.clone(),
                self.workspace_file.clone(),
            ));
        }
    }

    fn switch_workspace_to_dir(&mut self, dir: PathBuf) {
        let old_pairs: Vec<(PathBuf, String)> = self
            .workspace_folders
            .iter()
            .map(|f| (f.path.clone(), f.name.clone()))
            .collect();
        let folder = WorkspaceFolder::from_path(dir.clone());
        let new_pairs = vec![(folder.path.clone(), folder.name.clone())];
        self.workspace_file = None;
        self.workspace_root = dir.clone();
        self.workspace_folders = vec![folder];
        self.expanded_dirs.clear();
        self.expanded_dirs.insert(dir.clone());
        self.lsp.did_change_workspace_folders(&new_pairs, &old_pairs);
        self.fs_watcher = sabicode_fs::WorkspaceWatcher::new(&dir);
        self.rebuild_explorer_tree_rows();
        self.refresh_requested = true;
    }

    /// Connects to an SSH target, mirrors its workspace directory, and opens an interactive SSH terminal.
    pub(crate) fn connect_remote_ssh(&mut self, raw_spec: &str, cx: &mut Context<Self>) {
        let spec = raw_spec.strip_prefix("__create__:").unwrap_or(raw_spec).trim();
        let Some(target) = parse_ssh_target_input(spec) else {
            self.status_message = format!("Invalid SSH target: {spec}");
            return;
        };
        self.backup_local_workspace_if_needed();
        self.remote.connecting = true;
        self.status_message = format!("Connecting to SSH {}...", target.destination);
        let target_bg = target.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { sync_ssh_dir_to_local(&target_bg) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.remote.connecting = false;
                match res {
                    Ok((mirror, resolved_remote)) => {
                        let resolved_target = SshTarget {
                            destination: target.destination.clone(),
                            port: target.port,
                            remote_path: resolved_remote.clone(),
                        };
                        let (prog, args) = ssh_terminal_launch(&resolved_target);
                        wb.remote.authority = RemoteAuthority::Ssh {
                            target: resolved_target.clone(),
                            local_mirror: mirror.clone(),
                        };
                        wb.switch_workspace_to_dir(mirror.clone());
                        wb.panel_visible = true;
                        wb.active_panel_tab = PanelTab::Terminal;
                        wb.terminal_service.create_custom_terminal(
                            CustomLaunch {
                                name: Some(format!("SSH: {}", resolved_target.display_host())),
                                program: Some(prog),
                                args,
                                env: Vec::new(),
                            },
                            mirror,
                        );
                        wb.status_message = format!(
                            "Connected to SSH {} ({resolved_remote}).",
                            resolved_target.destination
                        );
                    }
                    Err(e) => {
                        wb.status_message = format!("SSH connection failed: {e}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Connects to a WSL distribution via Windows' native UNC mount (`\\wsl.localhost\<distro>\...`).
    pub(crate) fn connect_remote_wsl(&mut self, distro: &str, cx: &mut Context<Self>) {
        self.backup_local_workspace_if_needed();
        self.remote.connecting = true;
        self.status_message = format!("Connecting to WSL: {distro}...");
        let distro_owned = distro.to_string();
        cx.spawn(async move |this, cx| {
            let distro_bg = distro_owned.clone();
            let (linux_home, unc_root) = cx
                .background_executor()
                .spawn(async move {
                    let home = wsl_home_dir(&distro_bg);
                    let unc = wsl_unc_path(&distro_bg, &home);
                    (home, unc)
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.remote.connecting = false;
                wb.remote.authority = RemoteAuthority::Wsl {
                    distro: distro_owned.clone(),
                    linux_path: linux_home.clone(),
                };
                if unc_root.is_dir() {
                    wb.switch_workspace_to_dir(unc_root.clone());
                }
                let (prog, args) = wsl_terminal_launch(&distro_owned, Some(&linux_home));
                wb.panel_visible = true;
                wb.active_panel_tab = PanelTab::Terminal;
                wb.terminal_service.create_custom_terminal(
                    CustomLaunch {
                        name: Some(format!("WSL: {distro_owned}")),
                        program: Some(prog),
                        args,
                        env: Vec::new(),
                    },
                    wb.workspace_root.clone(),
                );
                wb.status_message = format!("Connected to WSL: {distro_owned} ({linux_home}).");
                cx.notify();
            });
        })
        .detach();
    }

    /// Attaches to a running Docker container by ID, mirrors its workdir, records published ports,
    /// and launches an interactive `docker exec -it` shell.
    pub(crate) fn connect_remote_container(&mut self, container_id: &str, cx: &mut Context<Self>) {
        let info = self
            .remote
            .cached_containers
            .iter()
            .find(|c| c.id == container_id)
            .cloned()
            .unwrap_or_else(|| ContainerInfo {
                id: container_id.to_string(),
                name: container_id.to_string(),
                image: String::new(),
                status: String::new(),
                published_ports: Vec::new(),
            });
        self.attach_container_info(info, String::new(), Vec::new(), cx);
    }

    fn attach_container_info(
        &mut self,
        info: ContainerInfo,
        preferred_workdir: String,
        extra_forward_ports: Vec<u16>,
        cx: &mut Context<Self>,
    ) {
        self.backup_local_workspace_if_needed();
        self.remote.connecting = true;
        self.status_message = format!("Attaching to container {}...", info.name);
        let id_bg = info.id.clone();
        let wd_bg = preferred_workdir.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { sync_container_dir_to_local(&id_bg, &wd_bg) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.remote.connecting = false;
                match res {
                    Ok((mirror, workdir)) => {
                        for &(host_port, container_port) in &info.published_ports {
                            let _ = wb.remote.tunnels.forward_port(
                                host_port,
                                container_port,
                                info.name.clone(),
                                info.image.clone(),
                                PortOrigin::ContainerPublished,
                                None,
                            );
                        }
                        for port in extra_forward_ports {
                            let _ = wb.remote.tunnels.forward_port(
                                port,
                                port,
                                info.name.clone(),
                                "devcontainer".into(),
                                PortOrigin::DevContainer,
                                None,
                            );
                        }
                        let (prog, args) = container_terminal_launch(&info.id, Some(&workdir));
                        wb.remote.authority = RemoteAuthority::Container {
                            id: info.id.clone(),
                            name: info.name.clone(),
                            image: info.image.clone(),
                            workdir: workdir.clone(),
                            local_mirror: mirror.clone(),
                        };
                        wb.switch_workspace_to_dir(mirror.clone());
                        wb.panel_visible = true;
                        wb.active_panel_tab = PanelTab::Terminal;
                        wb.terminal_service.create_custom_terminal(
                            CustomLaunch {
                                name: Some(format!("Container: {}", info.name)),
                                program: Some(prog),
                                args,
                                env: Vec::new(),
                            },
                            mirror,
                        );
                        wb.status_message =
                            format!("Attached to container '{}' ({workdir}).", info.name);
                    }
                    Err(e) => {
                        wb.status_message = format!("Container attach failed: {e}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads `.devcontainer/devcontainer.json`, configures declared `forwardPorts`, and attaches
    /// to a matching running container if present.
    pub(crate) fn reopen_in_devcontainer(&mut self, cx: &mut Context<Self>) {
        let Some(cfg) = find_devcontainer_config(&self.workspace_root) else {
            self.status_message =
                "No .devcontainer/devcontainer.json found in the workspace.".into();
            return;
        };
        let mut added = 0usize;
        for &port in &cfg.forward_ports {
            if self
                .remote
                .tunnels
                .forward_port(
                    port,
                    port,
                    cfg.name.clone(),
                    "devcontainer".into(),
                    PortOrigin::DevContainer,
                    None,
                )
                .is_ok()
            {
                added += 1;
            }
        }
        let cfg_name = cfg.name.clone();
        let cfg_image = cfg.image.clone();
        let cfg_wd = cfg.workspace_folder.clone();
        let cfg_ports = cfg.forward_ports.clone();
        cx.spawn(async move |this, cx| {
            let containers = cx
                .background_executor()
                .spawn(async move { discover_running_containers() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                let matched = containers.into_iter().find(|c| {
                    cfg_image
                        .as_deref()
                        .is_some_and(|img| c.image.contains(img) || img.contains(&c.image))
                        || c.name.to_ascii_lowercase().contains(&cfg_name.to_ascii_lowercase())
                });
                if let Some(info) = matched {
                    wb.attach_container_info(info, cfg_wd, cfg_ports, cx);
                } else {
                    wb.panel_visible = true;
                    wb.active_panel_tab = PanelTab::Ports;
                    wb.status_message = format!(
                        "Loaded Dev Container '{cfg_name}' ({added} forwarded port{}). Start the container to attach.",
                        if added == 1 { "" } else { "s" }
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes the active remote connection, stops tunnels, and restores the local workspace. VS Code closes
    /// the remote window, so its editors and shells go too: while one of those editors has unsaved changes
    /// the connection stays open (a save after closing would only reach the local mirror).
    pub(crate) fn close_remote_connection(&mut self) {
        if !self.remote.authority.is_remote() {
            self.status_message = "No remote connection is open.".into();
            return;
        }
        let mut roots: Vec<PathBuf> = match &self.remote.authority {
            RemoteAuthority::Ssh { local_mirror, .. } | RemoteAuthority::Container { local_mirror, .. } => {
                vec![local_mirror.clone()]
            }
            RemoteAuthority::Wsl { .. } | RemoteAuthority::Local => Vec::new(),
        };
        if self.remote.local_workspace_backup.is_some() {
            roots.extend(self.workspace_folders.iter().map(|f| f.path.clone()));
        }
        let in_remote = |t: &crate::EditorTab| t.file_path.as_deref().is_some_and(|p| roots.iter().any(|r| p.starts_with(r)));
        let mut unsaved: Vec<String> = self.all_tabs().filter(|t| in_remote(t) && t.is_dirty()).map(|t| t.title.clone()).collect();
        if !unsaved.is_empty() {
            unsaved.dedup();
            self.status_message = format!(
                "Save or revert the remote editors with unsaved changes before closing the connection: {}.",
                unsaved.join(", ")
            );
            return;
        }
        let remote_ids: Vec<u64> = self.all_tabs().filter(|t| in_remote(t)).map(|t| t.id).collect();
        for id in remote_ids {
            self.close_tab_by_id(id);
        }
        if let Some(launch) = self.remote_terminal_launch() {
            for i in (0..self.terminal_service.sessions.len()).rev() {
                if self.terminal_service.sessions[i].launch() == Some(&launch) {
                    self.terminal_service.kill_terminal(i);
                }
            }
        }
        self.remote.tunnels.stop_all();
        self.remote.authority = RemoteAuthority::Local;
        if let Some((root, folders, ws_file)) = self.remote.local_workspace_backup.take() {
            let old_pairs: Vec<(PathBuf, String)> = self
                .workspace_folders
                .iter()
                .map(|f| (f.path.clone(), f.name.clone()))
                .collect();
            let new_pairs: Vec<(PathBuf, String)> = folders
                .iter()
                .map(|f| (f.path.clone(), f.name.clone()))
                .collect();
            self.workspace_root = root.clone();
            self.workspace_folders = folders;
            self.workspace_file = ws_file;
            self.expanded_dirs.clear();
            for f in &self.workspace_folders {
                self.expanded_dirs.insert(f.path.clone());
            }
            self.lsp.did_change_workspace_folders(&new_pairs, &old_pairs);
            self.fs_watcher = sabicode_fs::WorkspaceWatcher::new(&root);
            self.rebuild_explorer_tree_rows();
            self.refresh_requested = true;
        }
        self.status_message = "Closed remote connection.".into();
    }

    /// The default shell of a remote window (`getDefaultProfile` resolves to the remote shell there), used by
    /// New Terminal and Split Terminal; `None` in a local window.
    pub(crate) fn remote_terminal_launch(&self) -> Option<CustomLaunch> {
        let (name, (program, args)) = match &self.remote.authority {
            RemoteAuthority::Local => return None,
            RemoteAuthority::Ssh { target, .. } => {
                (format!("SSH: {}", target.display_host()), ssh_terminal_launch(target))
            }
            RemoteAuthority::Wsl { distro, linux_path } => {
                (format!("WSL: {distro}"), wsl_terminal_launch(distro, Some(linux_path)))
            }
            RemoteAuthority::Container { id, name, workdir, .. } => {
                (format!("Container: {name}"), container_terminal_launch(id, Some(workdir)))
            }
        };
        Some(CustomLaunch { name: Some(name), program: Some(program), args, env: Vec::new() })
    }

    /// Streams a saved mirrored file back to the active SSH host or Docker container asynchronously.
    pub(crate) fn sync_saved_file_to_remote(&mut self, local_path: &Path, text: &str) {
        let Some(remote_path) = self.remote.authority.remote_path_for_local(local_path) else {
            return;
        };
        let (key, target) = match &self.remote.authority {
            RemoteAuthority::Ssh { target, .. } => (
                format!("ssh:{}:{:?}:{remote_path}", target.destination, target.port),
                WriteBackTarget::Ssh(target.clone()),
            ),
            RemoteAuthority::Container { id, .. } => {
                (format!("docker:{id}:{remote_path}"), WriteBackTarget::Container(id.clone()))
            }
            RemoteAuthority::Local | RemoteAuthority::Wsl { .. } => return,
        };
        self.remote.write_back.push(WriteBackJob { key, target, remote_path, bytes: text.as_bytes().to_vec() });
    }

    // ----------------------------------------------------------------------------------------------
    // Port Forwarding & Auto-Detection (`tunnelModel.ts` / `tunnelView.ts`)
    // ----------------------------------------------------------------------------------------------

    fn active_ssh_target(&self) -> Option<&SshTarget> {
        match &self.remote.authority {
            RemoteAuthority::Ssh { target, .. } => Some(target),
            _ => None,
        }
    }

    pub(crate) fn open_forward_port_input(&mut self) {
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::Ports;
        self.remote.port_input_open = true;
        self.input_focus = InputFocus::PortForwardInput;
        self.input_cursors
            .set_end(InputFocus::PortForwardInput, &self.remote.port_input);
    }

    pub(crate) fn submit_forward_port_input(&mut self) {
        let spec = self.remote.port_input.trim().to_string();
        if spec.is_empty() {
            self.remote.port_input_open = false;
            self.input_focus = InputFocus::Editor;
            return;
        }
        self.forward_port_from_spec(&spec);
        self.remote.port_input.clear();
        self.remote.port_input_open = false;
        self.input_cursors.set_end(InputFocus::PortForwardInput, "");
        self.input_focus = InputFocus::Editor;
    }

    pub(crate) fn forward_port_from_spec(&mut self, spec: &str) {
        let Some((local_port, remote_port)) = parse_port_forward_spec(spec) else {
            self.status_message =
                format!("Invalid port spec '{spec}' (use e.g. 3000 or 8080:3000).");
            return;
        };
        self.remote.dismissed_ports.remove(&remote_port);
        let ssh = self.active_ssh_target().cloned();
        match self.remote.tunnels.forward_port(
            local_port,
            remote_port,
            String::new(),
            String::new(),
            PortOrigin::Manual,
            ssh.as_ref(),
        ) {
            Ok(fp) => {
                self.status_message = format!(
                    "Forwarding port {} -> {}",
                    fp.remote_port, fp.local_address
                );
            }
            Err(e) => {
                self.status_message = e;
            }
        }
    }

    /// Scans locally listening TCP ports (`netstat`/`ss`/`lsof`) in background and adds them to PORTS.
    pub(crate) fn scan_listening_ports(&mut self, cx: &mut Context<Self>) {
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::Ports;
        self.status_message = "Scanning listening ports...".into();
        cx.spawn(async move |this, cx| {
            let discovered = cx
                .background_executor()
                .spawn(async move { probe_local_listening_ports() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                let ssh = wb.active_ssh_target().cloned();
                let added = wb.remote.tunnels.record_detected_ports(
                    &discovered,
                    PortOrigin::AutoDetected,
                    ssh.as_ref(),
                );
                wb.status_message = if added > 0 {
                    format!(
                        "Detected {added} listening port{}.",
                        if added == 1 { "" } else { "s" }
                    )
                } else {
                    format!(
                        "Port scan finished ({} total forwarded).",
                        wb.remote.tunnels.ports.len()
                    )
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Throttled (~1 s) scan of active terminal output for newly opened dev-server ports (`remote.autoForwardPorts`).
    pub(crate) fn remote_auto_detect_ports_tick(&mut self) -> bool {
        if let Some(err) = self.remote.write_back.take_error() {
            self.status_message = err;
            return true;
        }
        // Like VS Code, terminal output is only auto-forwarded in a remote window: local ports are already local.
        if !self.remote.authority.is_remote()
            || !self.remote.auto_forward
            || !self.config.get_bool("remote.autoForwardPorts").unwrap_or(true)
        {
            return false;
        }
        if self.remote.last_terminal_scan.elapsed() < Duration::from_secs(1) {
            return false;
        }
        self.remote.last_terminal_scan = Instant::now();
        let Some(session) = self.terminal_service.active_session() else {
            return false;
        };
        let screen = session.screen_text();
        if screen == self.remote.last_terminal_snapshot {
            return false;
        }
        self.remote.last_terminal_snapshot = screen.clone();
        let mut ports = detect_ports_in_text(&screen);
        ports.retain(|p| !self.remote.dismissed_ports.contains(p));
        if ports.is_empty() {
            return false;
        }
        let proc_title = session.title.clone();
        let pairs: Vec<(u16, String)> = ports.into_iter().map(|p| (p, proc_title.clone())).collect();
        let ssh = self.active_ssh_target().cloned();
        let added =
            self.remote
                .tunnels
                .record_detected_ports(&pairs, PortOrigin::AutoDetected, ssh.as_ref());
        if added > 0 {
            self.status_message = format!(
                "Auto-forwarded {} port{} from terminal output.",
                added,
                if added == 1 { "" } else { "s" }
            );
            true
        } else {
            false
        }
    }

    // ----------------------------------------------------------------------------------------------
    // PORTS Panel Renderer (`tunnelView.ts`)
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn render_ports_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let fg = self.c("foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let border = self.c("panel.border", 0x2B2B2B);
        let btn_bg = self.c("button.background", 0x0078D4);
        let btn_fg = self.c("button.foreground", 0xFFFFFF);
        let input_bg = self.c("input.background", 0x313131);
        let input_border = self.c("focusBorder", 0x0078D4);
        let link_fg = self.c("textLink.foreground", 0x3794FF);
        let auto_on = self.remote.auto_forward;

        let mut root = div().flex_1().min_h(px(0.0)).flex().flex_col();

        // Top toolbar
        let mut toolbar = div()
            .h(px(30.0))
            .w_full()
            .px(px(12.0))
            .border_b_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0));

        let mut left_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0));

        // Forward a Port button
        left_controls = left_controls.child(
            div()
                .px(px(8.0))
                .h(px(22.0))
                .rounded(px(2.0))
                .bg(btn_bg)
                .text_color(btn_fg)
                .text_size(px(11.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .hover(|s| s.opacity(0.9).cursor_pointer())
                .child(codicon(codicons::ADD, 12.0))
                .child("Forward a Port")
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.open_forward_port_input();
                        cx.notify();
                    }),
                ),
        );

        // Inline port input (`3000` or `8080:3000`)
        if self.remote.port_input_open {
            let focused = self.input_focus == InputFocus::PortForwardInput;
            left_controls = left_controls.child(
                div()
                    .w(px(210.0))
                    .h(px(22.0))
                    .px(px(6.0))
                    .bg(input_bg)
                    .border_1()
                    .border_color(if focused { input_border } else { border })
                    .rounded(px(2.0))
                    .flex()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.input_focus = InputFocus::PortForwardInput;
                            cx.notify();
                        }),
                    )
                    .child(self.render_text_input(
                        InputFocus::PortForwardInput,
                        &self.remote.port_input,
                        "Port (e.g. 3000 or 8080:3000)",
                        focused,
                    )),
            );
        }

        // Scan Listening Ports button
        left_controls = left_controls.child(
            div()
                .px(px(7.0))
                .h(px(22.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(border)
                .text_color(fg)
                .text_size(px(11.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                .child(codicon(codicons::RADIO_TOWER, 12.0))
                .child("Scan Ports")
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.scan_listening_ports(cx);
                        cx.notify();
                    }),
                ),
        );

        let remote_label = self
            .remote
            .authority
            .status_bar_label()
            .unwrap_or_else(|| "Local".into());

        let right_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .text_size(px(11.0))
            .text_color(muted)
            .child(
                div()
                    .px(px(6.0))
                    .h(px(20.0))
                    .rounded(px(2.0))
                    .border_1()
                    .border_color(if auto_on { input_border } else { border })
                    .text_color(if auto_on { fg } else { muted })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                    .child(if auto_on {
                        "Auto-Forward: On"
                    } else {
                        "Auto-Forward: Off"
                    })
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.remote.auto_forward = !this.remote.auto_forward;
                            cx.notify();
                        }),
                    ),
            )
            .child(SharedString::from(format!("Target: {remote_label}")));

        toolbar = toolbar.child(left_controls).child(right_controls);
        root = root.child(toolbar);

        if self.remote.tunnels.ports.is_empty() {
            return root.child(
                div()
                    .flex_1()
                    .px(px(20.0))
                    .py(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(muted)
                    .child("No forwarded ports. Forward a port to access locally running services or SSH/container endpoints.")
                    .child("Tip: Start a dev server in the Terminal to auto-detect ports, or click \"Forward a Port\" above."),
            );
        }

        // Table header
        let header = div()
            .h(px(24.0))
            .w_full()
            .px(px(12.0))
            .border_b_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .text_size(px(11.0))
            .text_color(muted)
            .child(div().w(px(76.0)).child("Port"))
            .child(div().flex_1().child("Forwarded Address"))
            .child(div().w(px(160.0)).child("Running Process"))
            .child(div().w(px(115.0)).child("Origin"))
            .child(div().w(px(76.0)).child("Visibility"))
            .child(div().w(px(72.0)).child("Actions"));

        let rows: Vec<gpui::Div> = self
            .remote
            .tunnels
            .ports
            .iter()
            .cloned()
            .map(|fp| {
                let remote_port = fp.remote_port;
                let url_open = fp.local_address.clone();
                let url_copy = fp.local_address.clone();
                let port_label = if fp.local_port == fp.remote_port {
                    format!("{}", fp.remote_port)
                } else {
                    format!("{} -> {}", fp.local_port, fp.remote_port)
                };
                let proc_text = if !fp.label.is_empty() && !fp.process_name.is_empty() {
                    format!("{} ({})", fp.label, fp.process_name)
                } else if !fp.process_name.is_empty() {
                    fp.process_name.clone()
                } else if !fp.label.is_empty() {
                    fp.label.clone()
                } else {
                    "-".into()
                };
                let vis_icon = match fp.visibility {
                    PortVisibility::Private => codicons::PLUG,
                    PortVisibility::Public => codicons::GLOBE,
                };

                div()
                    .h(px(26.0))
                    .w_full()
                    .px(px(12.0))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(fg)
                    .hover(|s| s.bg(tca(0xFFFFFF0D)))
                    .child(div().w(px(76.0)).child(SharedString::from(port_label)))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_color(link_fg)
                            .hover(|s| s.cursor_pointer())
                            .child(SharedString::from(fp.local_address.clone()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    webview_view::open_external(&url_open);
                                    this.status_message = format!("Opened {url_open} in browser.");
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .w(px(160.0))
                            .overflow_hidden()
                            .text_color(muted)
                            .child(SharedString::from(proc_text)),
                    )
                    .child(
                        div()
                            .w(px(115.0))
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(fp.origin.label()),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(fg)
                            .hover(|s| s.cursor_pointer())
                            .child(codicon(vis_icon, 12.0))
                            .child(fp.visibility.label())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    let ssh = this.active_ssh_target().cloned();
                                    this.status_message = match this.remote.tunnels.toggle_visibility(remote_port, ssh.as_ref()) {
                                        Ok(sabicode_remote::PortVisibility::Public) => format!(
                                            "Port {remote_port} is now Public: other machines on the network can connect to it."
                                        ),
                                        Ok(_) => format!("Port {remote_port} is now Private: only this machine can connect to it."),
                                        Err(e) => e,
                                    };
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .w(px(72.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::GLOBE, 13.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            webview_view::open_external(&fp.local_address);
                                            this.status_message =
                                                format!("Opened {} in browser.", fp.local_address);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::COPY, 13.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                url_copy.clone(),
                                            ));
                                            this.status_message = format!("Copied {url_copy}.");
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 13.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.remote.tunnels.stop_port(remote_port);
                                            this.remote.dismissed_ports.insert(remote_port);
                                            this.status_message =
                                                format!("Stopped forwarding port {remote_port}.");
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    )
            })
            .collect();

        root.child(header).child(
            div()
                .id("ports-panel-list")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
    }
}
