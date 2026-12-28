//! RustSteam uses the personal Windows distribution. Never apply
//! pending installers from the upstream client or close a running session.
use crate::app::SteamApp;
use egui::Ui;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use ui::{Theme, icons, widgets as w};

const REPO: &str = "https://github.com/devnsanchez/RustSteam/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Idle,
    Opening,
    Opened,
    Failed,
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);

fn resolve(local: Option<&Path>, home: Option<&Path>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    [
        local.map(|p| p.join(r"Programs\RustApps\RustPilot\rustpilot.exe")),
        home.map(|p| p.join(r".cargo\bin\rustpilot.exe")),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_absolute() && exists(path))
}

fn command(path: &Path, startup: bool) -> Command {
    let mut cmd = Command::new(path);
    cmd.args(["update", "aurora"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd.env_remove("RUSTPILOT_BATCH_V1")
        .env_remove("RUSTPILOT_CLOSED_ONLY");
    if startup {
        cmd.env("RUSTPILOT_UPDATE_STARTUP", "1")
            .stdout(Stdio::null());
    } else {
        cmd.env_remove("RUSTPILOT_UPDATE_STARTUP");
    }
    cmd
}

fn assistant(startup: bool) -> Option<Command> {
    let path = resolve(
        std::env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
        std::env::var_os("USERPROFILE").as_deref().map(Path::new),
        Path::is_file,
    )?;
    Some(command(&path, startup))
}

/// Only the primary, non-demo Windows UI reaches this point. A sleeping
/// worker also covers sessions running in the tray, without waking egui.
#[cfg(not(test))]
pub fn check_on_startup() {
    let _ = std::thread::Builder::new()
        .name("ruststeam-update-check".into())
        .spawn(|| loop {
            if let Some(mut cmd) = assistant(true) {
                let _ = cmd.status();
            }
            std::thread::sleep(std::time::Duration::from_secs(6 * 60 * 60));
        });
}

fn opened(success: bool, output: &[u8]) -> bool {
    success
        && serde_json::from_slice::<serde_json::Value>(output)
            .is_ok_and(|value| value["opened"] == true)
}

fn launch() -> bool {
    assistant(false)
        .and_then(|mut cmd| cmd.output().ok())
        .is_some_and(|result| opened(result.status.success(), &result.stdout))
}

/// Shared by the main menu, custom themes and Settings > About.
pub fn check(ctx: egui::Context, manual: bool) {
    if !manual {
        return;
    }
    let mut state = STATUS.lock().unwrap();
    if *state == Status::Opening {
        return;
    }
    *state = Status::Opening;
    drop(state);
    if std::thread::Builder::new()
        .name("ruststeam-update".into())
        .spawn(move || {
            let result = if launch() {
                Status::Opened
            } else {
                Status::Failed
            };
            *STATUS.lock().unwrap() = result;
            ctx.request_repaint();
        })
        .is_err()
    {
        *STATUS.lock().unwrap() = Status::Failed;
    }
}

pub fn tick(app: &mut SteamApp, ctx: &egui::Context) {
    if *STATUS.lock().unwrap() != Status::Failed {
        return;
    }
    let t = &app.prefs.theme;
    w::modal(ctx, egui::Id::unique("update-check")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.label(w::text_bold(i18n::BRAND, 16.0, t.text));
        ui.add_space(8.0);
        ui.label(w::text(
            "Assistant indisponible. Installez RustApps ou téléchargez la mise à jour.",
            13.5, t.text_dim,
        ));
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            let github = w::button(ui, t, None, "Ouvrir GitHub", w::Kind::Primary, w::Size::Sm).clicked();
            if github {
                crate::links::open_http(REPO);
            }
            if w::button(ui, t, None, "Fermer", w::Kind::Ghost, w::Size::Sm).clicked() || github {
                *STATUS.lock().unwrap() = Status::Idle;
            }
        });
    });
}

pub fn settings_ui(ui: &mut Ui, t: &Theme) {
    let state = *STATUS.lock().unwrap();
    w::card(t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(w::text_semibold(
            concat!("RustSteam · ", env!("CARGO_PKG_VERSION")),
            15.0,
            t.text,
        ));
        ui.add_space(4.0);
        let line = match state {
            Status::Opening => "Ouverture de RustPilot…",
            Status::Opened => "Assistant ouvert. Confirmez la mise à jour pour installer et relancer.",
            _ => "Après confirmation, RustSteam redémarre quand les transferts et les jeux sont terminés.",
        };
        ui.label(w::text(line, 13.0, t.text_dim));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(state != Status::Opening, |ui| {
                    w::button(
                        ui,
                        t,
                        Some(icons::REFRESH),
                        "Mettre à jour",
                        w::Kind::Primary,
                        w::Size::Md,
                    )
                })
                .inner
                .clicked()
            {
                check(ui.ctx().clone(), true);
            }
            if ui.link("GitHub").clicked() {
                crate::links::open_http(REPO);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_only_the_user_install_and_fixed_app_id() {
        let local = Some(Path::new(r"C:\User Test\AppData\Local"));
        let home = Some(Path::new(r"C:\User Test"));
        assert!(resolve(Some(Path::new("relative")), None, |_| true).is_none());
        assert!(resolve(local, home, |_| false).is_none());
        assert_eq!(
            resolve(local, home, |p| p.starts_with(r"C:\User Test\.cargo")).unwrap(),
            Path::new(r"C:\User Test\.cargo\bin\rustpilot.exe")
        );
        let cmd = command(&resolve(local, home, |_| true).unwrap(), false);
        assert_eq!(cmd.get_program(), r"C:\User Test\AppData\Local\Programs\RustApps\RustPilot\rustpilot.exe");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["update", "aurora"]);
    }

    #[test]
    fn only_the_startup_child_gets_the_silent_check_flag() {
        let profile = Path::new(r"C:\Test User");
        let startup = command(profile, true);
        let manual = command(profile, false);
        assert_eq!(startup.get_program(), manual.get_program());
        assert_eq!(startup.get_args().collect::<Vec<_>>(), ["update", "aurora"]);
        assert!(manual.get_envs().all(|(_, value)| value.is_none()));
        let assigned = startup.get_envs().filter_map(|(k, v)| v.map(|v| (k,v))).collect::<Vec<_>>();
        assert_eq!(assigned.len(), 1);
        assert_eq!(assigned[0].0, "RUSTPILOT_UPDATE_STARTUP");
        assert_eq!(assigned[0].1, "1");
    }

    #[test]
    fn requires_both_a_successful_exit_and_an_opened_assistant() {
        let ok = br#"{"opened":true}"#;
        assert!(opened(true, ok));
        assert!(!opened(false, ok));
        assert!(!opened(true, br#"{"opened":false}"#));
        assert!(!opened(true, br#"{"opened":"true"}"#));
        assert!(!opened(true, b""));
        assert!(!opened(true, b"invalid"));
    }
}
