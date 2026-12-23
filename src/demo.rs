//! Fake runs for `--demo`. Nothing here touches the system.

use std::time::Duration;

use async_channel::{Receiver, Sender};
use gtk::glib;

use crate::upgrade::{Change, Command, Progress, Restart};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scenario {
    Restart,
    NoRestart,
    Skipped,
    UpToDate,
    PasswordDismissed,
    Failure,
}

impl Scenario {
    pub const ALL: [Self; 6] = [
        Self::Restart,
        Self::NoRestart,
        Self::Skipped,
        Self::UpToDate,
        Self::PasswordDismissed,
        Self::Failure,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::NoRestart => "no-restart",
            Self::Skipped => "skipped",
            Self::UpToDate => "up-to-date",
            Self::PasswordDismissed => "password-dismissed",
            Self::Failure => "failure",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
}

const PACKAGES: [(&str, &str, &str); 9] = [
    ("glibc", "2.44-6", "2.44-7"),
    ("systemd", "260.1", "260.2"),
    ("openssl-libs", "3.5.6", "3.5.7"),
    ("mesa-dri-drivers", "26.2.5", "26.2.6"),
    ("pipewire", "1.6.4", "1.6.5"),
    ("firefox", "151.0", "151.0.1"),
    ("vim-minimal", "9.2.100", "9.2.112"),
    ("tzdata", "2026c", "2026d"),
    ("kernel", "7.0.9", "7.0.11"),
];

const MB: u64 = 1_000_000;

/// The run ended early. Holds the last thing to report.
struct Stop(Progress);

struct Demo {
    step: Duration,
    progress: Sender<Progress>,
    commands: Receiver<Command>,
}

pub async fn run(
    scenario: Scenario,
    step_ms: u64,
    progress: Sender<Progress>,
    commands: Receiver<Command>,
) {
    let demo = Demo {
        step: Duration::from_millis(step_ms),
        progress,
        commands,
    };
    let last = match demo.play(scenario).await {
        Ok(finished) => finished,
        Err(Stop(reason)) => reason,
    };
    demo.send(last).await;
}

impl Demo {
    async fn send(&self, progress: Progress) {
        // Fails only when the window is gone, and then nobody is listening.
        let _ = self.progress.send(progress).await;
    }

    /// Report something, wait a step, then stop if Cancel was pressed.
    async fn step(&self, progress: Progress) -> Result<(), Stop> {
        self.send(progress).await;
        glib::timeout_future(self.step).await;
        if let Ok(Command::Cancel) = self.commands.try_recv() {
            return Err(cancelled("Upgrade cancelled. Nothing was changed."));
        }
        Ok(())
    }

    async fn play(&self, scenario: Scenario) -> Result<Progress, Stop> {
        for repo in ["fedora", "updates", "vscode"] {
            self.step(Progress::Refreshing { repo: repo.into() })
                .await?;
        }
        self.step(Progress::Resolving).await?;

        if scenario == Scenario::UpToDate {
            return Ok(Progress::Finished {
                changed: vec![],
                skipped: vec![],
                restart: Restart::NotNeeded,
            });
        }
        if scenario == Scenario::PasswordDismissed {
            return Err(cancelled(
                "The password was not entered. Nothing was changed.",
            ));
        }

        self.step(Progress::Authorizing).await?;
        let total = 370 * MB;
        for tenth in 0..=10 {
            if scenario == Scenario::Failure && tenth == 6 {
                return Err(Stop(Progress::Failed {
                    reason: "Could not download firefox: no mirror answered. Nothing was changed."
                        .into(),
                }));
            }
            let done = total * tenth / 10;
            self.step(Progress::Downloading { done, total }).await?;
        }

        // From here on Cancel is ignored, as the real daemon does.
        let packages = match scenario {
            Scenario::Restart => &PACKAGES[..],
            _ => &PACKAGES[4..8],
        };
        for (i, (name, _, new)) in packages.iter().enumerate() {
            self.send(Progress::Installing {
                package: format!("{name} {new}"),
                index: i as u32 + 1,
                count: packages.len() as u32,
            })
            .await;
            glib::timeout_future(self.step).await;
            if *name == "kernel" {
                self.send(Progress::RunningScripts {
                    package: (*name).into(),
                    step: 1,
                })
                .await;
                glib::timeout_future(self.step * 6).await;
            }
        }

        Ok(Progress::Finished {
            changed: packages
                .iter()
                .map(|(name, old, new)| Change {
                    name: (*name).into(),
                    old: Some((*old).into()),
                    new: (*new).into(),
                })
                .collect(),
            skipped: match scenario {
                Scenario::Skipped => vec![
                    "Example Repository (repository): the update service does not trust its signing key"
                        .into(),
                    "obs-studio 33.0: needs libavcodec 62, which is not available".into(),
                    "obs-studio-libs 33.0: needs obs-studio 33.0".into(),
                ],
                _ => vec![],
            },
            restart: match scenario {
                Scenario::Restart => Restart::Needed,
                Scenario::Skipped => Restart::Unknown,
                _ => Restart::NotNeeded,
            },
        })
    }
}

fn cancelled(note: &str) -> Stop {
    Stop(Progress::Cancelled { note: note.into() })
}
