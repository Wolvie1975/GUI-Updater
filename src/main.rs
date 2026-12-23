mod demo;
mod dnf;
mod upgrade;
mod window;

use adw::prelude::*;
use gtk::glib;

use demo::Scenario;
use window::Mode;

const APP_ID: &str = "io.github.Wolvie1975.SystemUpdater";

const USAGE: &str = "Usage: system-updater [--demo[=SCENARIO]]

--demo plays a fake upgrade. Nothing on the system is changed.
Scenarios: ";

fn main() -> glib::ExitCode {
    let mode = match parse_args(std::env::args().skip(1)) {
        Ok(mode) => mode,
        Err(message) => {
            let names: Vec<_> = Scenario::ALL.iter().map(|s| s.id()).collect();
            eprintln!("{message}\n\n{USAGE}{}", names.join(", "));
            return glib::ExitCode::from(2);
        }
    };

    // The demo has its own ID, so it cannot be mistaken for a window that is already open.
    let id = match mode {
        Mode::Real => APP_ID.to_owned(),
        Mode::Demo { .. } => format!("{APP_ID}.Demo"),
    };
    let app = adw::Application::builder().application_id(id).build();
    app.connect_activate(move |app| {
        // Launching again, or clicking the notification, brings back a hidden window.
        match app.windows().first() {
            Some(window) => window.present(),
            None => window::Ui::new(Some(app), mode).present(),
        }
    });
    // Our own arguments are already handled, so GTK gets none.
    app.run_with_args::<&str>(&[])
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Mode, String> {
    let mut mode = Mode::Real;
    for arg in args {
        let scenario = match arg.strip_prefix("--demo") {
            Some("") => Scenario::Restart,
            Some(rest) => rest
                .strip_prefix('=')
                .and_then(Scenario::from_id)
                .ok_or_else(|| format!("Unknown option: {arg}"))?,
            None => return Err(format!("Unknown option: {arg}")),
        };
        mode = Mode::Demo {
            scenario,
            step_ms: 350,
        };
    }
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Mode, String> {
        parse_args(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn arguments() {
        assert!(matches!(parse(&[]), Ok(Mode::Real)));
        assert!(parse(&["--demo"]).is_ok());
        assert!(parse(&["--demo=nope"]).is_err());
        assert!(parse(&["--demolition"]).is_err());
        for scenario in Scenario::ALL {
            let Mode::Demo { scenario: got, .. } =
                parse(&[&format!("--demo={}", scenario.id())]).unwrap()
            else {
                panic!("not a demo");
            };
            assert_eq!(got, scenario);
        }
    }
}
