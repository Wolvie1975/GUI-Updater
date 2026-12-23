//! What a run reports, and how that maps onto the overall bar.

use async_channel::{Receiver, Sender};

use crate::demo::{self, Scenario};

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Refreshing {
        repo: String,
    },
    Resolving,
    Downloading {
        done: u64,
        total: u64,
    },
    /// `index` counts from 1.
    Installing {
        package: String,
        index: u32,
        count: u32,
    },
    RunningScripts {
        package: String,
    },
    ConfirmKey {
        user_id: String,
        fingerprint: String,
    },
    Finished {
        changed: Vec<Change>,
        skipped: Vec<String>,
        restart: Restart,
    },
    Cancelled {
        note: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub name: String,
    /// `None` for a new install.
    pub old: Option<String>,
    pub new: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Restart {
    Needed,
    NotNeeded,
    /// The check itself failed.
    Unknown,
}

/// What the window can tell a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Cancel,
    KeyAnswer(bool),
}

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Demo { scenario: Scenario, step_ms: u64 },
}

pub async fn run(mode: Mode, progress: Sender<Progress>, commands: Receiver<Command>) {
    match mode {
        Mode::Demo { scenario, step_ms } => demo::run(scenario, step_ms, progress, commands).await,
    }
}

pub const STAGES: usize = 4;

impl Progress {
    /// Index of the stage this belongs to, if it moves the run along.
    pub fn stage(&self) -> Option<usize> {
        match self {
            Self::Refreshing { .. } => Some(0),
            Self::Resolving => Some(1),
            Self::Downloading { .. } => Some(2),
            Self::Installing { .. } | Self::RunningScripts { .. } => Some(3),
            _ => None,
        }
    }

    /// Position of the overall bar from 0 to 1. `None` leaves it where it is.
    pub fn fraction(&self) -> Option<f64> {
        let part = |done: f64, total: f64| {
            if total > 0.0 {
                (done / total).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        match self {
            Self::Refreshing { .. } => Some(0.0),
            Self::Resolving => Some(0.08),
            Self::Downloading { done, total } => {
                Some(0.14 + 0.41 * part(*done as f64, *total as f64))
            }
            Self::Installing { index, count, .. } => {
                Some(0.55 + 0.45 * part(index.saturating_sub(1).into(), (*count).into()))
            }
            Self::Finished { .. } => Some(1.0),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_shares_match_the_spec() {
        let at = |p: Progress| p.fraction().unwrap();
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        let install = |index| Progress::Installing {
            package: String::new(),
            index,
            count: 9,
        };
        close(at(Progress::Resolving), 0.08);
        close(at(Progress::Downloading { done: 0, total: 10 }), 0.14);
        close(
            at(Progress::Downloading {
                done: 10,
                total: 10,
            }),
            0.55,
        );
        close(at(install(1)), 0.55);
        close(at(install(10)), 1.0);
    }

    #[test]
    fn odd_totals_stay_in_range() {
        for (done, total) in [(0, 0), (5, 0), (20, 10)] {
            let f = Progress::Downloading { done, total }.fraction().unwrap();
            assert!((0.14..=0.55 + 1e-9).contains(&f));
        }
    }
}
