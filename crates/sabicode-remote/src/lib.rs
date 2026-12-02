//! Remote Workspaces (SSH, WSL, Docker / Dev Containers) and Port Forwarding (`TunnelManager`),
//! ported from `reference/vscode/src/vs/workbench/contrib/remote/` and `src/vs/platform/tunnel/`.

pub mod container;
pub mod ssh;
pub mod tunnel;
pub mod wsl;

use std::path::PathBuf;

pub use container::{
    ContainerInfo, DevContainerConfig, container_terminal_launch, discover_running_containers,
    find_devcontainer_config, parse_devcontainer_json, parse_docker_port_mappings,
    parse_docker_ps_output, sync_container_dir_to_local, write_container_file,
};
pub use ssh::{
    SshHostConfig, SshTarget, load_user_ssh_hosts, parse_ssh_config, parse_ssh_target_input,
    ssh_terminal_launch, sync_ssh_dir_to_local, write_ssh_file,
};
pub use tunnel::{
    ForwardedPort, PortOrigin, PortVisibility, TunnelManager, detect_ports_in_text,
    parse_port_forward_spec, probe_local_listening_ports,
};
pub use wsl::{
    WslDistro, discover_wsl_distros, parse_wsl_list_output, wsl_home_dir, wsl_terminal_launch,
    wsl_unc_path,
};

/// Active remote authority of the workbench (mirrors VS Code's `remoteAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RemoteAuthority {
    #[default]
    Local,
    Ssh {
        target: SshTarget,
        local_mirror: PathBuf,
    },
    Wsl {
        distro: String,
        linux_path: String,
    },
    Container {
        id: String,
        name: String,
        image: String,
        workdir: String,
        local_mirror: PathBuf,
    },
}

impl RemoteAuthority {
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local)
    }

    /// Label shown on the bottom-left blue Status Bar Remote indicator (`remoteIndicator.ts`).
    pub fn status_bar_label(&self) -> Option<String> {
        match self {
            Self::Local => None,
            Self::Ssh { target, .. } => Some(format!("SSH: {}", target.display_host())),
            Self::Wsl { distro, .. } => Some(format!("WSL: {distro}")),
            Self::Container { name, .. } => Some(format!("Dev Container: {name}")),
        }
    }

    /// Maps a local file path inside a mirrored SSH/Container workspace back to its remote path.
    pub fn remote_path_for_local(&self, local_path: &std::path::Path) -> Option<String> {
        match self {
            Self::Ssh { target, local_mirror } => {
                let rel = local_path.strip_prefix(local_mirror).ok()?;
                let rel_posix = rel.to_string_lossy().replace('\\', "/");
                let base = target.remote_path.trim_end_matches('/');
                Some(if base.is_empty() {
                    format!("/{rel_posix}")
                } else {
                    format!("{base}/{rel_posix}")
                })
            }
            Self::Container { workdir, local_mirror, .. } => {
                let rel = local_path.strip_prefix(local_mirror).ok()?;
                let rel_posix = rel.to_string_lossy().replace('\\', "/");
                let base = workdir.trim_end_matches('/');
                Some(if base.is_empty() {
                    format!("/{rel_posix}")
                } else {
                    format!("{base}/{rel_posix}")
                })
            }
            Self::Local | Self::Wsl { .. } => None,
        }
    }
}
