//! The window and its four states.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use async_channel::Sender;
use gtk::{gio, glib};

use crate::demo::{self, Scenario};
use crate::dnf;
use crate::upgrade::{self, Change, Command, Progress, Restart, STAGES};

const READY: &str = "ready";
const RUNNING: &str = "running";
const DONE: &str = "done";
const FAILED: &str = "failed";

const STAGE_NAMES: [&str; STAGES] = [
    "Refresh package lists",
    "Work out changes",
    "Download",
    "Install",
];

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Real,
    Demo { scenario: Scenario, step_ms: u64 },
}

pub struct Ui {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    mode: Cell<Mode>,

    note: gtk::Label,
    last_upgrade: gtk::Label,
    upgrade: gtk::Button,

    title: gtk::Label,
    detail: gtk::Label,
    percent: gtk::Label,
    bar: gtk::ProgressBar,
    stages: Vec<(gtk::Label, gtk::Label)>,
    cancel: gtk::Button,

    done: adw::Bin,

    reason: gtk::Label,
    retry: gtk::Button,
    copy: gtk::Button,

    log: gtk::TextBuffer,
    last: RefCell<Option<Progress>>,
    commands: RefCell<Option<Sender<Command>>>,
}

impl Ui {
    pub fn new(app: Option<&adw::Application>, mode: Mode) -> Rc<Self> {
        load_css();
        let log = gtk::TextBuffer::new(None);

        // Ready
        let note = label("", &["warning"]);
        note.set_visible(false);
        let upgrade = button("Upgrade now", &["suggested-action", "pill"]);
        let ready = column(18);
        ready.set_valign(gtk::Align::Center);
        ready.append(&note);
        ready.append(&label("Upgrade this computer", &["title-1"]));
        let last_upgrade = label("", &["dim-label"]);
        ready.append(&last_upgrade);
        ready.append(&upgrade);
        ready.append(&label(
            "Checks for the newest packages, then installs all of them. You enter your password once.",
            &["dim-label"],
        ));

        // Running
        let title = left(label("", &["title-1"]));
        let detail = left(label("", &["dim-label"]));
        detail.set_wrap(false);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let percent = label("0%", &["percent", "numeric"]);
        percent.set_valign(gtk::Align::End);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 6);
        words.set_hexpand(true);
        words.append(&title);
        words.append(&detail);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        heading.append(&words);
        heading.append(&percent);

        let bar = gtk::ProgressBar::new();
        bar.update_property(&[gtk::accessible::Property::Label("Upgrade progress")]);

        let list = boxed_list();
        let stages = STAGE_NAMES
            .iter()
            .map(|name| {
                let (name, status) = (left(label(name, &[])), label("", &[]));
                list.append(&row(&name, &status));
                (name, status)
            })
            .collect();

        let cancel = button("Cancel", &["pill"]);
        let running = column(18);
        running.append(&heading);
        running.append(&bar);
        running.append(&list);
        running.append(&log_view(&log));
        running.append(&left(label(
            "You can close this window. The upgrade keeps going.",
            &["dim-label", "caption"],
        )));
        running.append(&cancel);

        // Failed
        let reason = label("", &[]);
        let retry = button("Try again", &["suggested-action", "pill"]);
        let copy = button("Copy log", &["pill"]);
        let failed = column(18);
        failed.append(&icon("dialog-error-symbolic", "error"));
        failed.append(&label("The upgrade did not finish", &["title-1"]));
        failed.append(&reason);
        failed.append(&log_view(&log));
        failed.append(&buttons(&[&copy, &retry]));

        let done = adw::Bin::new();
        let stack = gtk::Stack::new();
        stack.add_named(&ready, Some(READY));
        stack.add_named(&running, Some(RUNNING));
        stack.add_named(&done, Some(DONE));
        stack.add_named(&failed, Some(FAILED));

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let header = adw::HeaderBar::new();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));

        let window = adw::ApplicationWindow::builder()
            .title("System Updater")
            .default_width(640)
            .default_height(720)
            .content(&view)
            .build();
        window.set_application(app);

        let ui = Rc::new(Self {
            window,
            toasts,
            stack,
            mode: Cell::new(mode),
            note,
            last_upgrade,
            upgrade,
            title,
            detail,
            percent,
            bar,
            stages,
            cancel,
            done,
            reason,
            retry,
            copy,
            log,
            last: RefCell::default(),
            commands: RefCell::default(),
        });
        ui.connect(&header);
        ui.show_last_upgrade();
        ui
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn connect(self: &Rc<Self>, header: &adw::HeaderBar) {
        for start in [&self.upgrade, &self.retry] {
            let ui = self.clone();
            start.connect_clicked(move |_| ui.start());
        }

        let ui = self.clone();
        self.cancel.connect_clicked(move |button| {
            button.set_sensitive(false);
            button.set_label("Cancelling…");
            ui.command(Command::Cancel);
        });

        let ui = self.clone();
        self.copy.connect_clicked(move |button| {
            button.clipboard().set_text(&ui.log_text());
            ui.toasts.add_toast(adw::Toast::new("Log copied"));
        });

        let ui = self.clone();
        self.window.connect_close_request(move |window| {
            if ui.state() == RUNNING {
                window.set_visible(false);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });

        // Demo only: choose which run to play.
        let Mode::Demo { scenario, step_ms } = self.mode.get() else {
            return;
        };
        let names = Scenario::ALL.map(Scenario::id);
        let picker = gtk::DropDown::from_strings(&names);
        picker.set_tooltip_text(Some("Demo run to play next"));
        picker.set_selected(
            Scenario::ALL
                .iter()
                .position(|s| *s == scenario)
                .unwrap_or(0) as u32,
        );
        let ui = self.clone();
        picker.connect_selected_notify(move |picker| {
            if let Some(&scenario) = Scenario::ALL.get(picker.selected() as usize) {
                ui.mode.set(Mode::Demo { scenario, step_ms });
            }
        });
        header.pack_start(&picker);
    }

    fn show_last_upgrade(self: &Rc<Self>) {
        match self.mode.get() {
            Mode::Demo { .. } => self.last_upgrade.set_label("Last upgraded 5 days ago"),
            Mode::Real => {
                let ui = self.clone();
                glib::spawn_future_local(async move {
                    let last =
                        async { dnf::last_upgrade(&zbus::Connection::system().await?).await };
                    ui.last_upgrade.set_label(&match last.await {
                        Ok(Some(time)) => format!("Last upgraded {}", days_ago(time)),
                        Ok(None) => "No upgrades recorded yet".into(),
                        Err(error) => {
                            eprintln!("Could not read the upgrade history: {error}");
                            "Could not read when the last upgrade ran".into()
                        }
                    });
                });
            }
        }
    }

    fn restart(self: &Rc<Self>) {
        if let Mode::Demo { .. } = self.mode.get() {
            self.toasts
                .add_toast(adw::Toast::new("Demo: the computer would restart now"));
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let restart = async { dnf::restart_computer(&zbus::Connection::system().await?).await };
            if let Err(error) = restart.await {
                ui.toasts
                    .add_toast(adw::Toast::new(&format!("Could not restart: {error}")));
            }
        });
    }

    fn state(&self) -> String {
        self.stack
            .visible_child_name()
            .map(Into::into)
            .unwrap_or_default()
    }

    fn command(&self, command: Command) {
        if let Some(commands) = &*self.commands.borrow() {
            // Fails only when the run has already ended.
            let _ = commands.try_send(command);
        }
    }

    fn start(self: &Rc<Self>) {
        if self.state() == RUNNING {
            return;
        }
        self.log.set_text("");
        self.last.replace(None);
        self.note.set_visible(false);
        self.bar.set_fraction(0.0);
        self.percent.set_label("0%");
        self.cancel.set_label("Cancel");
        self.cancel.set_sensitive(true);
        self.cancel.set_visible(true);
        for ((name, _), text) in self.stages.iter().zip(STAGE_NAMES) {
            name.set_label(text);
        }
        self.show_stage(0);
        self.stack.set_visible_child_name(RUNNING);

        let (progress_tx, progress_rx) = async_channel::unbounded();
        let (command_tx, command_rx) = async_channel::unbounded();
        self.commands.replace(Some(command_tx));

        self.detail.set_label("Contacting the update service");
        match self.mode.get() {
            Mode::Real => glib::spawn_future_local(upgrade::run(progress_tx, command_rx)),
            Mode::Demo { scenario, step_ms } => {
                glib::spawn_future_local(demo::run(scenario, step_ms, progress_tx, command_rx))
            }
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(progress) = progress_rx.recv().await {
                ui.show(progress);
            }
            ui.commands.replace(None);
            // Never leave the window stuck if a run stops without a result.
            if ui.state() == RUNNING {
                ui.show(Progress::Failed {
                    reason: "The upgrade stopped without a result.".into(),
                });
            }
        });
    }

    fn show(self: &Rc<Self>, progress: Progress) {
        if let Some(line) = log_line(self.last.borrow().as_ref(), &progress) {
            self.log
                .insert(&mut self.log.end_iter(), &format!("{line}\n"));
        }
        if let Some(fraction) = progress.fraction() {
            // The bar never moves backwards.
            let fraction = fraction.max(self.bar.fraction());
            self.bar.set_fraction(fraction);
            self.percent.set_label(&format!("{:.0}%", fraction * 100.0));
        }
        if let Some(stage) = progress.stage() {
            self.show_stage(stage);
            self.cancel.set_visible(stage < 3);
        }

        match &progress {
            Progress::Refreshing { repo } => self.detail.set_label(repo),
            Progress::Resolving => self
                .detail
                .set_label("Comparing installed and available packages"),
            Progress::Authorizing => self
                .detail
                .set_label("Waiting for your permission to install"),
            Progress::CheckingRestart => self
                .detail
                .set_label("Checking whether a restart is needed"),
            Progress::Note(_) => {}
            Progress::Downloading { done, total } => {
                self.detail
                    .set_label(&format!("{} of {}", megabytes(*done), megabytes(*total)));
                self.stages[2]
                    .0
                    .set_label(&format!("Download {}", megabytes(*total)));
            }
            Progress::Installing {
                package,
                index,
                count,
            } => {
                self.detail
                    .set_label(&format!("Package {index} of {count}: {package}"));
                self.stages[3]
                    .0
                    .set_label(&format!("Install {}", packages(*count as usize)));
            }
            Progress::RunningScripts { package, .. } => {
                self.detail
                    .set_label(&format!("Running setup scripts for {package}"));
            }
            Progress::Finished {
                changed,
                skipped,
                restart,
            } => {
                self.done
                    .set_child(Some(&self.done_page(changed, skipped, *restart)));
                let body = match restart {
                    Restart::Needed => "Restart to finish.",
                    _ => "No action needed.",
                };
                let body = if skipped.is_empty() {
                    body
                } else {
                    "Something was skipped. Open the app for details."
                };
                self.finish(DONE, &done_title(changed, skipped), body);
            }
            Progress::Cancelled { note } => {
                self.note.set_label(note);
                self.note.set_visible(true);
                self.show_last_upgrade();
                self.finish(READY, "Upgrade cancelled", note);
            }
            Progress::Failed { reason } => {
                self.reason.set_label(reason);
                self.finish(FAILED, "The upgrade did not finish", reason);
            }
        }
        self.last.replace(Some(progress));
    }

    fn show_stage(&self, active: usize) {
        self.title.set_label(
            [
                "Refreshing",
                "Working out changes",
                "Downloading",
                "Installing",
            ][active],
        );
        for (i, (name, status)) in self.stages.iter().enumerate() {
            status.set_label(match i.cmp(&active) {
                std::cmp::Ordering::Less => "Done",
                std::cmp::Ordering::Equal => "In progress",
                std::cmp::Ordering::Greater => "Waiting",
            });
            for label in [name, status] {
                if i == active {
                    label.add_css_class("stage-active");
                } else {
                    label.remove_css_class("stage-active");
                }
            }
        }
    }

    /// Show the end state, and notify if the window was closed during the run.
    fn finish(&self, state: &str, title: &str, body: &str) {
        self.stack.set_visible_child_name(state);
        if !self.window.is_visible()
            && let Some(app) = self.window.application()
        {
            let notification = gio::Notification::new(title);
            notification.set_body(Some(body));
            app.send_notification(Some("finished"), &notification);
        }
    }

    fn done_page(
        self: &Rc<Self>,
        changed: &[Change],
        skipped: &[String],
        restart: Restart,
    ) -> gtk::Box {
        let page = column(18);
        page.append(&icon("object-select-symbolic", "success"));
        page.append(&label(&done_title(changed, skipped), &["title-1"]));
        page.append(&label(
            match restart {
                Restart::Needed => "Restart the computer to finish.",
                Restart::NotNeeded => "No restart needed.",
                Restart::Unknown => "Could not check whether a restart is needed.",
            },
            &[if restart == Restart::Unknown {
                "warning"
            } else {
                "dim-label"
            }],
        ));

        let lists = gtk::Box::new(gtk::Orientation::Vertical, 12);
        if !skipped.is_empty() {
            lists.append(&left(label("Skipped", &["heading", "warning"])));
            let list = boxed_list();
            for reason in skipped {
                list.append(&row(&left(label(reason, &[])), &label("", &[])));
            }
            lists.append(&list);
        }
        if !changed.is_empty() {
            lists.append(&left(label("Changed", &["heading"])));
            let list = boxed_list();
            for change in changed {
                let versions = match &change.old {
                    Some(old) => format!("{old} to {}", change.new),
                    None => format!("{} (new)", change.new),
                };
                list.append(&row(
                    &left(label(&change.name, &[])),
                    &label(&versions, &["dim-label", "numeric"]),
                ));
            }
            lists.append(&list);
        }
        lists.set_margin_end(3);
        lists.set_margin_start(3);
        lists.set_margin_bottom(3);
        page.append(
            &gtk::ScrolledWindow::builder()
                .child(&lists)
                .vexpand(true)
                .build(),
        );

        let close = button("Close", &["pill"]);
        let ui = self.clone();
        close.connect_clicked(move |_| ui.window.close());
        if restart == Restart::Needed {
            let now = button("Restart now", &["suggested-action", "pill"]);
            let ui = self.clone();
            now.connect_clicked(move |_| ui.restart());
            page.append(&buttons(&[&close, &now]));
        } else {
            page.append(&buttons(&[&close]));
        }
        page
    }

    fn log_text(&self) -> String {
        self.log
            .text(&self.log.start_iter(), &self.log.end_iter(), false)
            .into()
    }
}

fn log_line(last: Option<&Progress>, progress: &Progress) -> Option<String> {
    Some(match progress {
        Progress::Refreshing { repo } => format!("Refreshing {repo}"),
        Progress::Resolving => "Working out changes".into(),
        // One line for the whole download, not one per update.
        Progress::Downloading { .. } if matches!(last, Some(Progress::Downloading { .. })) => {
            return None;
        }
        Progress::Downloading { total, .. } => format!("Downloading {}", megabytes(*total)),
        Progress::Installing { package, .. } => format!("Installing {package}"),
        // Scripts between packages are too many to list.
        Progress::RunningScripts { step: 0, .. } | Progress::Authorizing => return None,
        Progress::RunningScripts { package, .. } => format!("Running setup scripts for {package}"),
        Progress::CheckingRestart => "Checking whether a restart is needed".into(),
        Progress::Note(note) => note.clone(),

        Progress::Finished {
            changed, skipped, ..
        } => done_title(changed, skipped),
        Progress::Cancelled { note } => note.clone(),
        Progress::Failed { reason } => format!("Failed: {reason}"),
    })
}

fn days_ago(time: i64) -> String {
    // Compare calendar days, so last night is "yesterday" this morning.
    let midnight = |time: glib::DateTime| {
        let (year, month, day) = time.ymd();
        glib::DateTime::from_local(year, month, day, 0, 0, 0.0)
    };
    let now = glib::DateTime::now_local().and_then(midnight);
    let then = glib::DateTime::from_unix_local(time).and_then(midnight);
    let (Ok(now), Ok(then)) = (now, then) else {
        return "at an unknown time".into();
    };
    // Days are 23 or 25 hours long when the clocks change.
    match (now.difference(&then).as_hours() + 12) / 24 {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

fn done_title(changed: &[Change], skipped: &[String]) -> String {
    match changed.len() {
        0 if !skipped.is_empty() => "No packages upgraded".into(),
        0 => "The system is up to date".into(),
        n => format!("{} upgraded", packages(n)),
    }
}

fn packages(n: usize) -> String {
    if n == 1 {
        "1 package".into()
    } else {
        format!("{n} packages")
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

fn load_css() {
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("style.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(classes.to_vec())
        .build();
    label.set_max_width_chars(50);
    label
}

fn left(label: gtk::Label) -> gtk::Label {
    label.set_xalign(0.0);
    label.set_justify(gtk::Justification::Left);
    label
}

fn button(text: &str, classes: &[&str]) -> gtk::Button {
    gtk::Button::builder()
        .label(text)
        .halign(gtk::Align::Center)
        .css_classes(classes.to_vec())
        .build()
}

fn buttons(items: &[&gtk::Button]) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.set_halign(gtk::Align::Center);
    for item in items {
        line.append(*item);
    }
    line
}

fn column(spacing: i32) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    column.set_margin_top(24);
    column.set_margin_bottom(24);
    column.set_margin_start(32);
    column.set_margin_end(32);
    column
}

fn icon(name: &str, class: &str) -> gtk::Image {
    let image = gtk::Image::from_icon_name(name);
    image.set_pixel_size(56);
    image.add_css_class(class);
    image
}

fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

fn row(start: &gtk::Label, end: &gtk::Label) -> gtk::ListBoxRow {
    start.set_hexpand(true);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.set_margin_top(11);
    line.set_margin_bottom(11);
    line.set_margin_start(16);
    line.set_margin_end(16);
    line.append(start);
    line.append(end);
    gtk::ListBoxRow::builder()
        .child(&line)
        .activatable(false)
        .build()
}

fn log_view(buffer: &gtk::TextBuffer) -> gtk::ScrolledWindow {
    let text = gtk::TextView::builder()
        .buffer(buffer)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(14)
        .right_margin(14)
        .top_margin(12)
        .bottom_margin(12)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&text)
        .vexpand(true)
        .css_classes(["log"])
        .build();
    // Follow the newest line.
    scroll
        .vadjustment()
        .connect_upper_notify(|a| a.set_value(a.upper() - a.page_size()));
    scroll
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(what: &str, ready: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn settle(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        wait("settle", || Instant::now() >= end);
    }

    /// Save a picture of the window when SNAPSHOT_DIR is set.
    fn picture(ui: &Ui, name: &str) {
        let Ok(dir) = std::env::var("SNAPSHOT_DIR") else {
            return;
        };
        settle(400);
        // Nothing is showing the window, so GTK draws no frames. Lay it out and draw it here.
        ui.stack.set_transition_type(gtk::StackTransitionType::None);
        let (w, h) = (640, 720);
        ui.window.measure(gtk::Orientation::Horizontal, -1);
        ui.window.measure(gtk::Orientation::Vertical, w);
        ui.window.allocate(w, h, -1, None);
        let content = ui.window.first_child().unwrap();
        let snapshot = gtk::Snapshot::new();
        let shade = if adw::StyleManager::default().is_dark() {
            0.13
        } else {
            0.98
        };
        let back = gtk::gdk::RGBA::new(shade, shade, shade, 1.0);
        snapshot.append_color(
            &back,
            &gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32),
        );
        ui.window.snapshot_child(&content, &snapshot);
        let node = snapshot.to_node().unwrap();
        let texture = ui.window.renderer().unwrap().render_texture(node, None);
        texture.save_to_png(format!("{dir}/{name}.png")).unwrap();
    }

    fn play(ui: &Rc<Ui>, scenario: Scenario) {
        ui.mode.set(Mode::Demo {
            scenario,
            step_ms: 20,
        });
        ui.start();
        assert_eq!(ui.state(), RUNNING);
    }

    fn ended(ui: &Ui) -> bool {
        ui.state() != RUNNING && ui.commands.borrow().is_none()
    }

    /// GTK allows one UI thread, so every run is played from this one test.
    #[test]
    #[ignore = "needs a display; use scripts/ui-test.sh"]
    fn every_demo_run() {
        adw::init().unwrap();
        let ui = Ui::new(
            None,
            Mode::Demo {
                scenario: Scenario::Restart,
                step_ms: 20,
            },
        );
        ui.present();
        picture(&ui, "ready");

        play(&ui, Scenario::Restart);
        wait("installing", || {
            matches!(
                &*ui.last.borrow(),
                Some(Progress::Installing { index: 5, .. })
            )
        });
        assert!(!ui.cancel.is_visible(), "no Cancel while installing");
        ui.window.close();
        assert!(!ui.window.is_visible(), "closing hides the window");
        wait("restart run", || ended(&ui));
        assert_eq!(ui.state(), DONE);
        assert_eq!(ui.bar.fraction(), 1.0);
        ui.present();
        picture(&ui, "done-restart");

        for (scenario, state) in [
            (Scenario::NoRestart, DONE),
            (Scenario::Skipped, DONE),
            (Scenario::UpToDate, DONE),
            (Scenario::PasswordDismissed, READY),
            (Scenario::Failure, FAILED),
        ] {
            play(&ui, scenario);
            wait(scenario.id(), || ended(&ui));
            assert_eq!(ui.state(), state, "{}", scenario.id());
            picture(&ui, scenario.id());
        }
        assert!(ui.log_text().contains("Failed: Could not download firefox"));

        play(&ui, Scenario::NoRestart);
        wait("download", || {
            matches!(&*ui.last.borrow(), Some(Progress::Downloading { .. }))
        });
        ui.cancel.emit_clicked();
        wait("cancel", || ended(&ui));
        assert_eq!(ui.state(), READY);
        assert!(ui.note.label().contains("cancelled"));

        ui.mode.set(Mode::Demo {
            scenario: Scenario::Restart,
            step_ms: 250,
        });
        if std::env::var_os("SNAPSHOT_DIR").is_some() {
            ui.start();
            wait("slow install", || {
                matches!(
                    &*ui.last.borrow(),
                    Some(Progress::Installing { index: 3, .. })
                )
            });
            picture(&ui, "running");
        }
    }
}
