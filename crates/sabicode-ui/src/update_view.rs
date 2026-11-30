//! Update notice (`IUpdateService` and the workbench's update contribution): checks for a newer release on
//! GitHub, announces it with a notification ("There is an available update.") and offers it in the Manage
//! menu ("Download Update"). `update.mode` works as in VS Code: `none` never checks, `manual` only from
//! "Check for Updates...", `start` once after startup, `default` after startup and then every hour.
//! SabiCode does not download or install anything: Download Update opens the release's page.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use sabicode_core::wake::WakingSender;
use sabicode_marketplace::update::{self, AvailableUpdate, BuildInfo};

use crate::exthost_view::ExtNotification;
use crate::{SabiWorkbench, perf, webview_view};

/// The first automatic check, then the next ones (`scheduleCheckForUpdates`).
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// `StateType` of the update service, for what SabiCode does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum UpdatePhase {
    /// `update.mode: none`, or a build made from source.
    #[default]
    Disabled,
    Idle,
    CheckingForUpdates,
    AvailableForDownload(AvailableUpdate),
}

/// A check's result; `explicit` checks report "no updates" and errors too.
type CheckResult = (bool, Result<Option<AvailableUpdate>, String>);

#[derive(Default)]
pub(crate) struct UpdateState {
    pub phase: UpdatePhase,
    tx: Option<WakingSender<CheckResult>>,
    rx: Option<Receiver<CheckResult>>,
    /// The release already announced (the hourly checks do not repeat the notification).
    announced: Option<String>,
}

impl SabiWorkbench {
    /// Starts the automatic checks of this window, as `update.mode` says.
    pub(crate) fn update_start(&mut self) {
        let mode = self.config.get_str("update.mode").unwrap_or_else(|| "default".into());
        let build = BuildInfo::current();
        if !build.can_check() || mode == "none" || perf::bench_mode() {
            self.update.phase = UpdatePhase::Disabled;
            return;
        }
        self.update.phase = UpdatePhase::Idle;
        let (tx, rx) = channel();
        let tx = WakingSender(tx);
        self.update.rx = Some(rx);
        self.update.tx = Some(tx.clone());
        if mode == "manual" {
            return;
        }
        let periodic = mode != "start";
        std::thread::spawn(move || {
            std::thread::sleep(FIRST_CHECK);
            loop {
                if tx.send((false, update::check(&build))).is_err() || !periodic {
                    break;
                }
                std::thread::sleep(CHECK_INTERVAL);
            }
        });
    }

    /// Results of checks (from the pump). Returns whether anything changed.
    pub(crate) fn update_tick(&mut self) -> bool {
        let Some(rx) = &self.update.rx else { return false };
        let results: Vec<CheckResult> = rx.try_iter().collect();
        if results.is_empty() {
            return false;
        }
        for (explicit, result) in results {
            match result {
                Ok(Some(available)) => {
                    if explicit || self.update.announced.as_deref() != Some(available.tag.as_str()) {
                        self.update.announced = Some(available.tag.clone());
                        self.update_notify(
                            "info",
                            "There is an available update.",
                            &[("Download Update", "update.downloadUpdate"), ("Later", "")],
                        );
                    }
                    self.update.phase = UpdatePhase::AvailableForDownload(available);
                }
                Ok(None) => {
                    self.update.phase = UpdatePhase::Idle;
                    if explicit {
                        self.update_notify("info", "There are currently no updates available.", &[]);
                    }
                }
                Err(error) => {
                    // A failed automatic check stays quiet; the next one tries again.
                    if self.update.phase == UpdatePhase::CheckingForUpdates {
                        self.update.phase = UpdatePhase::Idle;
                    }
                    if explicit {
                        self.update_notify("error", &format!("Could not check for updates: {error}."), &[]);
                    }
                }
            }
        }
        true
    }

    fn update_notify(&mut self, severity: &str, message: &str, actions: &[(&str, &str)]) {
        self.xh.notifications.push(ExtNotification {
            request: None,
            severity: severity.into(),
            message: message.into(),
            source: String::new(),
            items: actions.iter().map(|(label, _)| label.to_string()).collect(),
            commands: actions.iter().map(|(_, id)| id.to_string()).collect(),
        });
    }

    /// `update.checkForUpdate` and `update.downloadUpdate`.
    pub(crate) fn update_command(&mut self, id: &str) -> bool {
        match id {
            "update.checkForUpdate" => match &self.update.phase {
                UpdatePhase::Disabled if !BuildInfo::current().can_check() => {
                    self.update_notify(
                        "info",
                        "This build was made from source, so it does not check for updates.",
                        &[("Open Releases", "update.downloadUpdate")],
                    );
                }
                UpdatePhase::Disabled => {
                    self.update_notify("info", "Updates are turned off (\"update.mode\": \"none\").", &[]);
                }
                UpdatePhase::CheckingForUpdates => {}
                _ => {
                    let Some(tx) = self.update.tx.clone() else { return true };
                    self.update.phase = UpdatePhase::CheckingForUpdates;
                    std::thread::spawn(move || {
                        let _ = tx.send((true, update::check(&BuildInfo::current())));
                    });
                }
            },
            "update.downloadUpdate" => match &self.update.phase {
                UpdatePhase::AvailableForDownload(available) => webview_view::open_external(&available.url),
                _ => webview_view::open_external(update::RELEASES_PAGE),
            },
            _ => return false,
        }
        true
    }

    /// The Manage menu's update entry (`getUpdateAction`): label, command and whether it is enabled.
    pub(crate) fn update_menu_entry(&self) -> Option<(&'static str, &'static str, bool)> {
        match self.update.phase {
            UpdatePhase::Disabled => None,
            UpdatePhase::Idle => Some(("Check for &&Updates...", "update.checkForUpdate", true)),
            UpdatePhase::CheckingForUpdates => Some(("Checking for Updates...", "update.checkForUpdate", false)),
            UpdatePhase::AvailableForDownload(_) => Some(("D&&ownload Update", "update.downloadUpdate", true)),
        }
    }

    /// The Manage gear shows a badge while an update is available.
    pub(crate) fn update_available(&self) -> bool {
        matches!(self.update.phase, UpdatePhase::AvailableForDownload(_))
    }
}
