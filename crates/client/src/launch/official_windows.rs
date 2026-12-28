//! Windows official Steam launches. Never fall back to the windowless host.
//! The launch target is the immutable SteamID from the originating session.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const STEAM: &str = r"Software\Valve\Steam";
const DIFFERENT: &str = "Le compte de Steam ne correspond pas au profil RustSteam. Sélectionnez le même compte dans Steam, puis relancez le jeu.";
const LOGIN: &str = "Steam attend une connexion. Vérifiez le compte et Steam Guard dans Steam, puis relancez le jeu.";
const BUSY: &str = "Steam est occupé ou sa session n’est pas vérifiable. Terminez le jeu ou le transfert en cours, puis réessayez.";
const CANCELLED: &str = "Lancement annulé.";

#[derive(Clone, Copy, PartialEq, Debug)]
struct Session {
    pid: u32,
    user: u32,
}

fn account(steam_id: u64) -> Result<u32, String> {
    let user = model::account_id(steam_id);
    if steam_id >> 32 != 0x01100001 || user == 0 {
        return Err("Impossible d’identifier le profil RustSteam. Reconnectez-vous.".into());
    }
    Ok(user)
}

// ActiveUser alone can be left behind when Steam exits or restarts.
// Require a stable PID from the registered instance and its live image.
fn current(exe: &Path) -> Option<Session> {
    let pid = win::reg_dword(ACTIVE, "pid")?;
    let user = win::reg_dword(ACTIVE, "ActiveUser")?;
    if pid == 0
        || user == 0
        || !win::same_executable(pid, exe)
        || win::reg_dword(ACTIVE, "pid") != Some(pid)
        || win::reg_dword(ACTIVE, "ActiveUser") != Some(user)
    {
        return None;
    }
    Some(Session { pid, user })
}

fn check_stop(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn wait_session(exe: &Path, stop: &AtomicBool, timeout: Duration) -> Result<Session, String> {
    let until = Instant::now() + timeout;
    let mut previous = None;
    while Instant::now() < until {
        check_stop(stop)?;
        let now = current(exe);
        if let Some(s) = now
            && previous == now
        {
            return Ok(s);
        }
        previous = now;
        std::thread::sleep(Duration::from_millis(350));
    }
    Err(LOGIN.into())
}

// Only request a normal Steam exit. Never kill Steam, interrupt a reported
// game/download, or shut down a client whose session has since changed.
fn idle(exe: &Path) -> bool {
    if win::reg_dword(STEAM, "RunningAppID") != Some(0) {
        return false;
    }
    let Some(root) = exe.parent() else {
        return false;
    };
    let Ok(libraries) = local::library_folders(root) else {
        return false;
    };
    !libraries.is_empty()
        && libraries.iter().all(|lib| {
            win::processes_in(&lib.join("steamapps").join("common")).is_empty()
                && local::scan_library(lib)
                    .iter()
                    .all(|g| g.state != model::InstallState::Downloading && !app_running(g.app_id))
        })
}

fn can_switch(old_remembered: bool, target_remembered: bool, idle: bool) -> Result<(), String> {
    if !old_remembered || !target_remembered {
        return Err(DIFFERENT.into());
    }
    if !idle {
        return Err(BUSY.into());
    }
    Ok(())
}

fn close_idle(exe: &Path, session: Session, stop: &AtomicBool) -> Result<(), String> {
    if !idle(exe) || current(exe) != Some(session) {
        return Err(BUSY.into());
    }
    check_stop(stop)?;
    quiet(Command::new(exe).arg("-shutdown"))
        .spawn()
        .map_err(|e| format!("Impossible de fermer Steam normalement ({e})."))?;
    if !wait_until(Duration::from_secs(60), || {
        !official_steam_open() || stop.load(Ordering::Acquire)
    }) {
        return Err(BUSY.into());
    }
    check_stop(stop)
}

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        restore_login_later();
    }
}

fn open(exe: &Path, steam_id: u64, offline: bool, stop: &AtomicBool) -> Result<Session, String> {
    let remembered = remembered_account(steam_id).is_some();
    if !remembered && offline {
        return Err(LOGIN.into());
    }
    if !restore_login_files() {
        return Err(BUSY.into());
    }
    {
        // Keep the delayed restore worker from undoing a new selection
        // between saving the journal and the new Steam process appearing.
        let _lock = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        check_stop(stop)?;
        if official_steam_open() {
            return Err(BUSY.into());
        }
        let mut cmd = Command::new(exe);
        if remembered {
            auto_login(steam_id, offline).ok_or("Steam n’a pas pu sélectionner le compte mémorisé. Vérifiez votre connexion dans Steam.")?;
            cmd.arg("-silent");
        }
        // Unremembered accounts need Steam's normal interactive sign-in.
        // RustSteam never passes a password or session token.
        check_stop(stop)?;
        if official_steam_open() {
            return Err(BUSY.into());
        }
        quiet(&mut cmd)
            .spawn()
            .map_err(|e| format!("Impossible de démarrer Steam ({e})."))?;
    }
    let session = wait_session(exe, stop, Duration::from_secs(100))?;
    Ok(session)
}

fn prepare(
    exe: &Path,
    steam_id: u64,
    offline: bool,
    stop: &AtomicBool,
) -> Result<(Session, bool), String> {
    let user = account(steam_id)?;
    check_stop(stop)?;
    if official_steam_open() {
        let session = wait_session(exe, stop, Duration::from_secs(40))?;
        if session.user == user {
            return Ok((session, false));
        }
        // Do not log out an account which could not be restored. Steam's
        // own shutdown protocol can decline or ask for confirmation.
        let old_id = (steam_id & !0xffff_ffff) | u64::from(session.user);
        can_switch(
            remembered_account(old_id).is_some(),
            remembered_account(steam_id).is_some(),
            idle(exe),
        )?;
        close_idle(exe, session, stop)?;
    }
    let session = open(exe, steam_id, offline, stop)?;
    if session.user != user {
        return Err(DIFFERENT.into());
    }
    Ok((session, true))
}

/// Last check immediately at the launch boundary. A PID change even for
/// the same user means a new Steam session, not the one we just checked.
fn dispatch(
    user: u32,
    verified: Session,
    observed: Option<Session>,
    stop: &AtomicBool,
    send: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    check_stop(stop)?;
    if user == 0 || verified.user != user || verified.pid == 0 || observed != Some(verified) {
        return Err(DIFFERENT.into());
    }
    send()
}

pub(super) fn run(
    app_id: AppId,
    args: &LaunchArgs,
    steam_id: u64,
    offline: bool,
    stop: &AtomicBool,
    started: impl FnOnce(),
) -> Result<(), String> {
    let connect = safe_connect_args(&args.connect)?;
    let user = account(steam_id)?;
    let exe = steam_exe().ok_or("Steam officiel est introuvable. Installez Steam, puis connectez-vous au compte choisi dans RustSteam.")?;
    if app_id == 0 || app_running(app_id) {
        return Err(BUSY.into());
    }
    check_stop(stop)?;
    // Reserve the same Steam slot as the windowless host. No overlap,
    // double launch or concurrent change of sign-in preferences.
    let _slot = HostCount::acquire().map_err(|_| BUSY)?;
    swap_restore_now();
    let _restore = Restore;
    let (session, ours) = prepare(&exe, steam_id, offline, stop)?;
    let opts = UserOptions::parse(&args.user);
    let mut cmd = Command::new(&exe);
    cmd.arg("-applaunch")
        .arg(app_id.to_string())
        .args(&opts.args)
        .args(&connect);
    if app_running(app_id) {
        return Err(BUSY.into());
    }
    dispatch(user, session, current(&exe), stop, || {
        quiet(&mut cmd)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Steam n’a pas pu lancer le jeu ({e})."))
    })?;

    let until = Instant::now() + Duration::from_secs(600);
    loop {
        check_stop(stop)?;
        if current(&exe) != Some(session) {
            return Err(DIFFERENT.into());
        }
        if app_running(app_id) {
            break;
        }
        if Instant::now() >= until {
            return Err("Vérifiez la mise à jour ou le message de lancement dans Steam.".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    started();
    while app_running(app_id) && win::same_executable(session.pid, &exe) {
        std::thread::sleep(Duration::from_millis(350));
    }
    if ours && current(&exe) == Some(session) {
        // Leave a pre-existing Steam client, a new session or an active
        // transfer alone. Never close another game after a user switch.
        let _ = close_idle(&exe, session, &AtomicBool::new(false));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const TARGET: u64 = 76561198000000002;

    #[test]
    fn only_a_matching_stable_steam_account_can_launch() {
        let user = account(TARGET).unwrap();
        let correct = Session { pid: 987, user };
        let other = Session {
            user: user + 1,
            ..correct
        };
        let restart = Session {
            pid: 456,
            ..correct
        };
        let stop = AtomicBool::new(false);
        let mut sent = 0;
        for (verified, now) in [
            (other, Some(other)),
            (correct, Some(other)),
            (correct, None),
            (correct, Some(restart)),
            (other, Some(correct)),
        ] {
            assert!(
                dispatch(user, verified, now, &stop, || {
                    sent += 1;
                    Ok(())
                })
                .is_err()
            );
        }
        assert_eq!(sent, 0);
        dispatch(user, correct, Some(correct), &stop, || {
            sent += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, 1);
        stop.store(true, Ordering::Release);
        assert!(dispatch(user, correct, Some(correct), &stop, || panic!("cancelled")).is_err());
        assert!(account(0).is_err());
        assert!(account(0x0110000100000000).is_err());
        assert!(account(123).is_err());
    }

    #[test]
    fn switch_requires_two_remembered_profiles_and_an_idle_client() {
        for old in [false, true] {
            for new in [false, true] {
                for idle in [false, true] {
                    assert_eq!(can_switch(old, new, idle).is_ok(), old && new && idle);
                }
            }
        }
    }

    #[test]
    fn concurrent_steam_setting_changes_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stub.vdf");
        std::fs::write(&file, "old").unwrap();
        replace_settings(&file, "old", "new").unwrap();
        assert!(replace_settings(&file, "old", "later").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    }

    #[test]
    #[ignore = "opt-in Windows integration test. Start the selected remembered Steam account, no game"]
    fn official_steam_signin_only() {
        let steam_id: u64 = std::env::var("AURORA_VERIFY_STEAM_PROFILE")
            .expect("Explicit profile required")
            .parse()
            .unwrap();
        let wanted = account(steam_id).unwrap();
        let exe = steam_exe().unwrap();
        assert!(
            !official_steam_open() && !steam_running(),
            "Steam must be closed before this test"
        );
        assert!(remembered_account(steam_id).is_some());
        assert!(!pending_path().exists());
        let stop = AtomicBool::new(false);
        let _slot = HostCount::acquire().unwrap();
        let previous = win::reg_string(STEAM, "AutoLoginUser");
        let restore = Restore;
        let (session, started) = prepare(&exe, steam_id, false, &stop).unwrap();
        assert!(started);
        std::thread::sleep(Duration::from_secs(5));
        dispatch(wanted, session, current(&exe), &stop, || {
            println!("Verified matching Steam profile and official process. No game launched.");
            Ok(())
        })
        .unwrap();
        let (same, opened_again) = prepare(&exe, steam_id, false, &stop).unwrap();
        assert!(!opened_again && same == session);
        println!("Verified reuse of existing Steam session.");
        close_idle(&exe, session, &stop).unwrap();
        drop(restore);
        assert!(restore_login_files() && !pending_path().exists());
        assert!(
            win::reg_string(STEAM, "AutoLoginUser") == previous,
            "Steam login preference changed"
        );
        println!("Steam closed normally. Windows preference restored. No pending login changes.");
    }

    #[test]
    #[ignore = "local preflight, reads the installed Steam library without starting Steam"]
    fn steam_profiles_preflight() {
        let profiles = crate::store::load();
        let users = std::fs::read_to_string(steam_config("loginusers.vdf").unwrap()).unwrap();
        let cfg = std::fs::read_to_string(steam_config("config.vdf").unwrap()).unwrap();
        let mut confirmed = 0;
        for p in profiles {
            if remembered_account(p.steam_id).is_none() {
                continue;
            }
            account(p.steam_id).unwrap();
            let (after, config, changes) = plan_auto_login(&users, &cfg, p.steam_id, false);
            let targets: Vec<_> = key_values(&after, "AutoLogin")
                .into_iter()
                .filter(|v| v.1 == "1")
                .collect();
            assert!(targets.len() == 1 && targets[0].0 == p.steam_id.to_string());
            let (restored, restored_cfg) = undo_auto_login(&after, &config, &changes);
            assert!(users == restored && cfg == restored_cfg);
            confirmed += 1;
        }
        println!("Automatic account selections and exact restores simulated: {confirmed}");
        assert!(confirmed > 0);
    }
}
