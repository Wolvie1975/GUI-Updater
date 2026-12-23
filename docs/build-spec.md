# System Updater build spec

Last updated: 2026-12-23

## Goal

One button upgrades the whole Fedora system and shows progress from start to finish. It is a personal tool for one Fedora 45 desktop. The result matches this command:

```bash
sudo dnf upgrade --refresh -y
```

**In scope**

- Refresh repository data, then install every available RPM update straight away
- One password prompt, then no more questions
- Live progress for each stage, the current package, and a log
- A clear finish: what changed, what was skipped, and whether a restart is needed

**Out of scope**

- Picking individual packages
- Flatpak and firmware updates
- Install on restart, scheduling and Fedora version upgrades

## How it runs the upgrade

The app asks Fedora’s `dnf5daemon-server` to do the work over D-Bus. The daemon uses the same library as `dnf`, and it reports progress as structured signals, so there is no terminal output to parse.

| Part of the command | What the app calls |
| --- | --- |
| `sudo` | Polkit’s `CheckAuthorization` for `org.rpm.dnf.v0.rpm.execute_trusted_transaction`, which shows the system password prompt |
| `--refresh` | `Base.clean("expire-cache")`, then `Base.read_all_repos()` |
| `upgrade` | `rpm.Rpm.upgrade([])`, then `Goal.resolve()` |
| `-y` | `Goal.do_transaction()` twice, first with `downloadonly`, then to install. There is no confirmation screen. Resolve result 0 or 1 continues; 2 fails. |

Open a session with `SessionManager.open_session` first and close it at the end. All names are under `org.rpm.dnf.v0` ([API reference](https://dnf5.readthedocs.io/en/stable/dnf_daemon/dnf5daemon_dbus_api.8.html)).

**Why two steps:** `Goal.cancel` does not work while a transaction runs. In dnf5daemon-server 5.4.10 it waits for the lock that the transaction holds. The app asks for the password first, then downloads only, which cannot change the system. Cancel closes the D-Bus connection and leaves. Polkit remembers the password for about five minutes, so a slower download may bring a second prompt before the install.

**First use:** the daemon creates its cache by copying the system’s, which may be old, and `clean` fails until that exists. If `/var/cache/dnf5daemon-server` is missing, call `read_all_repos`, `clean`, then `Base.reset` before the normal steps.

**When the upgrade includes the daemon:** `dnf5daemon-server` is restarted near the end of its own upgrade, and `do_transaction` returns an error although every package was installed. If the plan includes that package and `do_transaction` fails, check that every planned package is installed. If so, show Done and recommend a restart. Otherwise show Failed.

The `pkexec dnf` fallback is not needed, because one password covers the run.

## Progress

The window shows one overall bar and four stages. Each stage is driven by a call returning or by a signal.

| Stage | Starts | Detail shown | Share of bar |
| --- | --- | --- | --- |
| Refresh package lists | Button pressed | Repository name | 8% |
| Work out changes | `read_all_repos` returns | Package counts | 6% |
| Download | Password prompt opens | MB done, from `download_progress`, of the total `download_size` from `resolve` | 41% |
| Install | `transaction_before_begin` | Current package and count, from `transaction_action_start` and `transaction_action_progress` | 45% |

- The run ends when the installing `do_transaction` returns or errors. `transaction_after_complete` only covers the RPM step, so it misses failed downloads, cancellation and a refused password.
- `download_add_new` can describe a repository as well as a package, so it does not mark the start of a stage
- Download IDs start with `repo:` or `package:`. Small packages may send only `download_end`, so count those as complete.
- `download_mirror_failure` is not a failed download. The daemon tries another mirror.
- `transaction_action_start` also reports the removal of old versions, as action 1. Leave those out of the package count.
- Setup scripts run after the last package, and took about as long as the packages in the test (45 of 94 seconds). Give packages 30% of the bar and scripts the last 15%, and show “Running setup scripts” from `transaction_script_start`.
- A repository that fails is left out without an error. Only a `download_end` with status 2 says so, so list those on Done as skipped.
- Ignore signals whose session path is not ours
- Each signal also adds a line to the log

## Screens

There is one window with four states. The first three are drawn below as concept D. Package names, versions and sizes in the images are sample data.

| State | Shows | Buttons |
| --- | --- | --- |
| Ready | When the last upgrade ran, by this app or any other tool | Upgrade now |
| Running | Bar, stages, current package, log | Cancel, until downloading ends |
| Done | Packages changed, packages skipped and why, restart message if needed | Restart now (only if needed), Close |
| Failed | Plain reason, with the log open | Try again, Copy log |

If there is nothing to upgrade, Done says the system is up to date. It still lists skipped packages and any restart that is due.

**Skipped packages:** if some packages cannot be upgraded, install the rest and call out the skipped ones on Done, taken from the `Skipped` items that `resolve` returns. Each has a short `reason_skipped`, such as “conflict”. `Goal.get_transaction_problems_string()` has the full explanation, which goes in the log.

**Restart message:** after a run, run `dnf --assumeno needs-restarting --json` and read `reboot_required`. If true, Done says a restart is needed. `--assumeno` stops it from waiting on a signing key question. If it fails, say the restart check failed instead of saying no restart is needed.

**Last upgraded:** read the newest transaction with upgraded packages from `History.list`. It also gives the old and new versions for Done.

**Cancelled:** pressing Cancel or dismissing the password prompt returns to Ready with a short note, not Failed.

**Ready**

<img src="images/concept-d-1-ready.png" alt="Ready screen with one Upgrade now button" width="480">

**Running**

<img src="images/concept-d-2-running.png" alt="Running screen at 78%, with a progress bar, four stages and a log" width="480">

**Done**

<img src="images/concept-d-3-done.png" alt="Done screen listing upgraded packages, with Close and Restart now buttons" width="480">

## Safety

- **Closing the window** during a run hides it. The app keeps going and sends a notification at the end.
- **Sleep and shutdown** are blocked while installing. The daemon does this itself.
- **Cancel** is offered only through the download stage, because an install cannot be stopped safely.
- **Removals:** `allow_erasing` stays false, so nothing is removed to make an upgrade fit. Packages blocked by this are skipped and called out.
- **New signing keys** are never accepted by the app. When the daemon is allowed to ask, it asks for a password before it shows whose key it is. An unknown package key stops the run before anything is installed, with advice to run `sudo dnf upgrade` in a terminal, which shows the key.
- **Keys for package lists** (`repo_gpgcheck=1`) are kept separately by the daemon, so it skips such a repository even if `dnf` already trusts the key. See the README for the one-time fix.
- **Another package manager running:** RPM refuses to start and gives no reason. If the run fails before the first package, say that another program may be installing packages.
- **Version:** require dnf5 5.4.7 or later, which fixes [CVE-2026-111253](https://bugzilla.redhat.com/show_bug.cgi?id=2567312).

## Stack

Rust with a small set of crates, in one binary:

- `gtk4` and `libadwaita` for the window
- `zbus` for D-Bus calls and signals
- `async-channel` to pass progress and commands between the run and the window

```
system-updater/
  src/
    main.rs       app start
    window.rs     the four states
    style.css     the few styles libadwaita lacks
    upgrade.rs    runs the upgrade, emits Progress
    dnf.rs        zbus proxies for org.rpm.dnf.v0
    demo.rs       fake run for --demo
    bin/
      daemon-test.rs  runs a real upgrade in a VM and prints every signal
  scripts/
    ui-test.sh    plays every demo run off screen
    vm.sh         manages the test VMs
    build-rpm.sh  builds the RPM
  data/           .desktop file, icon, metainfo
  system-updater.spec
  releases/       finished RPMs and directions
```

```rust
pub enum Progress {
    Refreshing { repo: String },
    Resolving,
    Authorizing,
    Downloading { done: u64, total: u64 },
    Installing { package: String, index: u32, count: u32 },
    /// `step` counts scripts after the last package.
    RunningScripts { package: String, step: u32 },
    CheckingRestart,
    /// Only for the log.
    Note(String),
    Finished { changed: Vec<Change>, skipped: Vec<String>, restart: Restart },
    Cancelled { note: String },
    Failed { reason: String },
}

pub struct Change {
    pub name: String,
    pub old: Option<String>, // None for a new install
    pub new: String,
}

pub enum Restart {
    Needed,
    NotNeeded,
    Unknown,
}
```

Build it on Fedora 45:

```bash
sudo dnf install rust cargo gtk4-devel libadwaita-devel dnf5daemon-server
cargo run -- --demo
```

Install it as a locally built RPM. It does not need to meet Fedora’s packaging rules.

## Milestones

1. **Window with a fake run.** Built. `--demo` plays every state, including failure, skipped packages and cancellation.
2. **Command-line test of the daemon.** Done, see the results below. A small Rust program runs the upgrade in a Fedora 45 VM and prints every signal. Done when it needs one password and changes the same packages as the `dnf` command on a cloned VM.
3. **Join the two.** Built, see the results below. Done when a kernel upgrade in the VM shows correct progress and asks for a restart.
4. **Package it.** Built. RPM, icon and menu entry, tested from COSMIC’s app menu in the VM.

**Milestone 2 results** (dnf5 5.4.10, 2026-12-23): an upgrade of 175 packages, plus 6 new ones, needed one password and left the same 460 packages as `dnf upgrade --refresh -y` on the twin VM. Refreshing and working out changes need no password.

**Milestone 3 results** (COSMIC in a VM, 2026-12-23): 181 packages with one password, correct progress, a notification with the window closed, and a restart into the new kernel. Also tested: Cancel while downloading, a dismissed and a wrong password, an untrusted key, RPM’s lock held by another program, no network, and an upgrade of the daemon itself.

## Open decisions

- [x] Can refresh and install share one password prompt? Yes, if the download takes less than about five minutes.
- [x] App name: “System Updater”. Personal use, so no need for a unique name.
- [x] License: none for now. Choose one before sharing the app.

## Earlier concepts

These came before the scope was cut to one button. They are kept for reference and show features that are now out of scope.

- [A. By impact](images/concept-a-by-impact.png): one list grouped by when each update installs
- [B. Workbench](images/concept-b-workbench.png): a package table with filters and a details panel
- [C. Now, restart, after](images/concept-c-now-restart-after.png): the update as three stages
