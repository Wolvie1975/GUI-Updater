# System Updater build spec

Last updated: 2026-12-22

## Goal

One button upgrades the whole Fedora system and shows progress from start to finish. The result matches this command:

```bash
sudo dnf upgrade --refresh -y
```

**In scope**

- Refresh repository data, then install every available RPM update straight away
- One password prompt, then no more questions
- Live progress for each stage, the current package, and a log
- A clear finish: what changed, and whether a restart is needed

**Out of scope**

- Picking individual packages
- Flatpak and firmware updates
- Install on restart, scheduling and Fedora version upgrades

## How it runs the upgrade

The app asks Fedora’s `dnf5daemon-server` to do the work over D-Bus. The daemon uses the same library as `dnf`, and it reports progress as structured signals, so there is no terminal output to parse.

| Part of the command | What the app calls |
| --- | --- |
| `sudo` | Nothing. Polkit shows the system password prompt. |
| `--refresh` | `Base.clean("expire-cache")`, then `Base.read_all_repos()` |
| `upgrade` | `rpm.Rpm.upgrade([])`, then `Goal.resolve()` |
| `-y` | `Goal.do_transaction()` straight after a clean resolve, with no confirmation screen |

Open a session with `SessionManager.open_session` first and close it at the end. All names are under `org.rpm.dnf.v0` ([API reference](https://dnf5.readthedocs.io/en/stable/dnf_daemon/dnf5daemon_dbus_api.8.html)).

**Fallback:** if the daemon route cannot keep to one password prompt, run `pkexec dnf upgrade --refresh -y` and show its output as the log. Progress would then be by stage only.

## Progress

The window shows one overall bar and four stages. Each stage is driven by a call returning or by a signal.

| Stage | Starts | Detail shown | Share of bar |
| --- | --- | --- | --- |
| Refresh package lists | Button pressed | Repository name | 8% |
| Work out changes | `read_all_repos` returns | Package counts | 6% |
| Download | `download_add_new` | MB done of total, from `download_progress` | 41% |
| Install | `transaction_before_begin` | Current package and count, from `transaction_action_start` and `transaction_action_progress` | 45% |

- The run ends on `transaction_after_complete`, which carries success or failure
- Ignore signals whose session path is not ours
- Each signal also adds a line to the log

## Screens

There is one window with four states. The first three are drawn below as concept D. Package names, versions and sizes in the images are sample data.

| State | Shows | Buttons |
| --- | --- | --- |
| Ready | When the last upgrade ran | Upgrade now |
| Running | Bar, stages, current package, log | Cancel, until downloading ends |
| Done | Packages changed, restart needed or not | Restart now, Close |
| Failed | Plain reason, with the log open | Try again, Copy log |

If there is nothing to upgrade, Done says the system is up to date.

**Ready**

<img src="images/concept-d-1-ready.png" alt="Ready screen with one Upgrade now button" width="480">

**Running**

<img src="images/concept-d-2-running.png" alt="Running screen at 78%, with a progress bar, four stages and a log" width="480">

**Done**

<img src="images/concept-d-3-done.png" alt="Done screen listing upgraded packages, with Close and Restart now buttons" width="480">

## Safety

- **Closing the window** during a run hides it. The app keeps going and sends a notification at the end.
- **Sleep and shutdown** are blocked with a logind inhibitor while installing.
- **Cancel** is offered only through the download stage, because the daemon does not accept it later.
- **Removals:** `allow_erasing` stays false, so an upgrade that needs to remove a package to resolve fails with the reason.
- **New signing keys** are the one exception to no questions. Show the fingerprint and ask.
- **Timeout:** raise the D-Bus limit for `do_transaction`, since an upgrade can run for many minutes.
- **Version:** require dnf5 5.4.7 or later, which fixes [CVE-2026-111253](https://bugzilla.redhat.com/show_bug.cgi?id=2567312).

## Stack

Rust with a small set of crates, in one binary:

- `gtk4` and `libadwaita` for the window
- `zbus` for D-Bus calls and signals
- `tracing` for logs to the journal

```
system-updater/
  src/
    main.rs       app start
    window.rs     the four states
    upgrade.rs    runs the upgrade, emits Progress
    dnf.rs        zbus proxies for org.rpm.dnf.v0
    demo.rs       fake run for --demo
  data/           .desktop file, icon, metainfo
  system-updater.spec
```

```rust
pub enum Progress {
    Refreshing { repo: String },
    Resolving,
    Downloading { done: u64, total: u64 },
    Installing { package: String, index: u32, count: u32 },
    Finished { changed: u32, restart: bool },
    Failed { reason: String },
}
```

Build it on Fedora 45:

```bash
sudo dnf install rust cargo gtk4-devel libadwaita-devel dnf5daemon-server
cargo run -- --demo
```

Ship it as an RPM.

## Milestones

1. **Window with a fake run.** `--demo` plays every state, including failure.
2. **Command-line test of the daemon.** A small Rust program runs the upgrade in a Fedora 45 VM and prints every signal. Done when it needs one password and changes the same packages as the `dnf` command on a cloned VM.
3. **Join the two.** Done when a kernel upgrade in the VM shows correct progress and asks for a restart.
4. **Package it.** RPM, icon and menu entry.

## Open decisions

- [ ] Can refresh and install share one password prompt? Milestone 2 answers this and decides whether the fallback is needed.
- [ ] App name. “System Updater” is a placeholder.
- [ ] License.

## Earlier concepts

These came before the scope was cut to one button. They are kept for reference and show features that are now out of scope.

- [A. By impact](images/concept-a-by-impact.png): one list grouped by when each update installs
- [B. Workbench](images/concept-b-workbench.png): a package table with filters and a details panel
- [C. Now, restart, after](images/concept-c-now-restart-after.png): the update as three stages
