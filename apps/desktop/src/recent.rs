//! Windows recent games are resolved from this user's library, not from
//! the shared install manifest's LastPlayed or the last store page viewed.
use crate::app::SteamApp;
use crate::builtin::library::{Library, MainAction, is_game_kind};
use client::{Event, state::Phase};
use extensions::{Action, Env};
use model::{AppId, InstallState, InstalledGame, OwnedApp, SteamId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod windows_list;

const LIMIT: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Game {
    pub id: AppId,
    pub name: String,
    pub icon: Option<PathBuf>,
    exe_icon: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct History {
    played: BTreeMap<SteamId, BTreeMap<AppId, u64>>,
    removed: BTreeMap<SteamId, BTreeSet<AppId>>,
}

impl History {
    fn record(&mut self, account: SteamId, id: AppId, when: u64) {
        if id == 0 || account == 0 || when == 0 { return; }
        let played = self.played.entry(account).or_default();
        let latest = played.entry(id).or_default();
        *latest = (*latest).max(when);
        if played.len() > 64 {
            if let Some((&oldest, _)) = played.iter().min_by_key(|(_, t)| **t) {
                played.remove(&oldest);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Shelf {
    account: SteamId,
    games: Vec<Game>,
    // At startup only: the last remembered profile can provide a Jump
    // List while the user is still on the normal account picker.
    initial: bool,
    updated: Option<Instant>,
    title: String,
}

impl Shelf {
    pub fn invalidate(&mut self) { self.updated = None; }
}

pub(crate) fn games(app: &SteamApp) -> Vec<Game> {
    if app.state.phase == Phase::LoggedIn && app.recent.account == app.state.steam_id {
        app.recent.games.clone()
    } else {
        Vec::new()
    }
}

pub(crate) fn event(app: &mut SteamApp, e: &Event) {
    if app.demo { return; }
    match e {
        Event::GameStarted { app_id } => {
            let when = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let account = app.state.steam_id;
            app.prefs.recent_history.record(account, *app_id, when);
            if let Some(skip) = app.prefs.recent_history.removed.get_mut(&account) {
                skip.remove(app_id);
            }
        }
        Event::PlayerGames { steam_id, result: Ok(rows) } if *steam_id == app.state.steam_id => {
            for row in rows {
                if let Some(time) = row.last_played && app.local.games.iter().any(|g| g.app_id == row.app_id) {
                    app.prefs.recent_history.record(*steam_id, row.app_id, time);
                }
            }
        }
        Event::LoggedOut { .. } | Event::LoginFailed(_) | Event::LoggedIn { .. }
        | Event::Apps(_) | Event::DownloadFinished { .. } | Event::GameStopped { .. } => {}
        _ => return,
    }
    app.recent.invalidate();
}

fn eligible(g: &InstalledGame, owned: &OwnedApp, hidden: &BTreeSet<AppId>) -> bool {
    g.app_id != 0 && g.app_id == owned.app_id && !hidden.contains(&g.app_id)
        && g.state == InstallState::Installed && is_game_kind(&owned.kind)
        && owned.launch.iter().any(|l| l.runs_on_this_os() && !l.executable.trim().is_empty())
}

fn choose(
    local: &local::LocalState, owned: &BTreeMap<AppId, OwnedApp>,
    history: &History, account: SteamId, hidden: &BTreeSet<AppId>,
    last_played: impl Fn(&InstalledGame) -> u64,
) -> Vec<Game> {
    let mut ranked = Vec::new();
    for g in &local.games {
        let Some(app) = owned.get(&g.app_id) else { continue };
        let time = last_played(g).max(history.played.get(&account).and_then(|m| m.get(&g.app_id)).copied().unwrap_or_default());
        if time == 0 || !eligible(g, app, hidden) { continue; }
        ranked.push((time, g, app));
    }
    ranked.sort_by_key(|(when, g, _)| (std::cmp::Reverse(*when), g.app_id));
    let mut seen = BTreeSet::new();
    ranked.into_iter().filter_map(|(_, g, app)| {
        if !seen.insert(g.app_id) || !g.install_dir.is_dir() { return None; }
        // Some Steam manifests use appid_<number> as the display name.
        // Prefer the title in this account's library, then the local title.
        let name = [app.name.trim(), g.name.trim()].into_iter()
            .find(|s| crate::profile_titles::useful_name(s))?;
        let name: String = name.chars().filter(|c| !c.is_control()).take(120).collect();
        if !crate::profile_titles::useful_name(name.trim()) { return None; }
        let icon = local_icon(&local.steam_root, app);
        let exe_icon = crate::links::game_icon(Some(app), &g.install_dir);
        Some(Game { id: g.app_id, name, icon, exe_icon })
    }).take(LIMIT).collect()
}

fn local_icon(root: &Path, app: &OwnedApp) -> Option<PathBuf> {
    let hash = app.icon.as_ref()?;
    if root.as_os_str().is_empty() || hash.len() != 40 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
    let file = root.join("steam").join("games").join(format!("{hash}.ico"));
    file.is_file().then_some(file)
}

fn startup(app: &SteamApp) -> Option<(SteamId, Vec<Game>)> {
    let login = app.prefs.auto_login.as_ref()?;
    let id = app.saved.iter().find(|saved| &saved.account_name == login)?.steam_id;
    let cache = client::offline::load_account(id).filter(|c| c.steam_id == id)?;
    let owned = cache.apps.into_iter().map(|g| (g.app_id, g)).collect();
    let usage = local::playtime(&app.local.steam_root, model::account_id(id));
    let hidden = app.prefs.hidden_for_startup(id);
    Some((id, choose(&app.local, &owned, &app.prefs.recent_history, id, &hidden,
        |g| usage.get(&g.app_id).and_then(|v| v.last_played).unwrap_or_default())))
}

fn active(app: &mut SteamApp) -> Vec<Game> {
    let Some(owned) = app.state.apps.as_ref() else { return vec![] };
    let env = Env {
        state: &app.state, local: &app.local, theme: &app.prefs.theme,
        zoom: app.prefs.zoom, client: &app.client, actions: &mut Vec::new(),
    };
    let Some(hidden) = app.registry.with_ext::<Library, _>("library", env, |lib, _| lib.hidden_set()) else { return vec![] };
    choose(&app.local, owned, &app.prefs.recent_history, app.state.steam_id, &hidden,
        |g| g.last_played.unwrap_or_default())
}

pub(crate) fn update(app: &mut SteamApp) {
    if app.demo || app.links.waiting() { return; }
    let title = i18n::t!("Recent games");
    let first = !app.recent.initial;
    if !first && app.recent.title == title && app.recent.updated.is_some_and(|t| t.elapsed() < Duration::from_secs(8)) {
        return;
    }
    let (account, list) = if app.state.phase == Phase::LoggedIn {
        (app.state.steam_id, active(app))
    } else if first {
        startup(app).unwrap_or_default()
    } else if app.recent.updated.is_some() {
        // Keep startup suggestions only until the first session event.
        return;
    } else {
        (0, Vec::new())
    };
    let changed = first || account != app.recent.account || app.recent.games != list || app.recent.title != title;
    app.recent.initial = true;
    app.recent.updated = Some(Instant::now());
    if !changed { return; }
    app.recent.account = account;
    app.recent.games = list;
    app.recent.title = title.to_owned();
    let removed = app.prefs.recent_history.removed.entry(account).or_default();
    match windows_list::publish(title, &app.recent.games, removed) {
        Ok(count) => tracing::info!("RustSteam Jump List: {count} recent games published"),
        Err(e) => tracing::warn!("RustSteam Jump List could not be updated: {e}"),
    }
}

/// Both Windows surfaces use exactly the library's Play action. Recheck
/// ownership and availability even if Explorer kept an old pinned link.
pub(crate) fn play(app: &mut SteamApp, id: AppId, actions: &mut Vec<Action>) {
    if app.demo || id == 0 || app.state.phase != Phase::LoggedIn || app.state.steam_id == 0 { return; }
    let env = Env {
        state: &app.state, local: &app.local, theme: &app.prefs.theme,
        zoom: app.prefs.zoom, client: &app.client, actions,
    };
    let playable = app.registry.with_ext::<Library, _>("library", env, |lib, ctx| {
        play_checked(lib, ctx, id)
    }).unwrap_or(false);
    if !playable {
        app.recent.invalidate();
        actions.push(Action::Navigate { page: "library".into(), arg: Some(id.to_string()) });
    }
}

fn play_checked(lib: &mut Library, ctx: &mut extensions::Ctx<'_>, id: AppId) -> bool {
    let Some(g) = ctx.local.games.iter().find(|g| g.app_id == id) else { return false };
    let Some(owned) = ctx.state.apps.as_ref().and_then(|a| a.get(&id)) else { return false };
    if !eligible(g, owned, &lib.hidden_set()) || !g.install_dir.is_dir() || lib.launch_dialog_pending()
        || lib.main_action(ctx, id) != MainAction::Play { return false; }
    lib.run_main_action(ctx, id);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn installed(id: AppId) -> InstalledGame {
        InstalledGame {
            app_id: id, name: format!("Game-{id}"), install_dir: std::env::temp_dir(),
            library: PathBuf::new(), size_on_disk: 1, last_updated: None,
            last_update_bytes: None, last_played: Some(id.into()), playtime_minutes: None,
            state: InstallState::Installed,
        }
    }

    fn owned(id: AppId) -> OwnedApp {
        OwnedApp {
            app_id: id, kind: "game".into(),
            launch: vec![model::LaunchOption { executable: "fixture.exe".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn ranking_is_per_account_and_filters_unavailable_or_hidden_games() {
        let mut h = History::default();
        let mut local = local::LocalState::default();
        local.games = (1..=12).map(installed).collect();
        local.games.push(installed(6));
        let mut catalog: BTreeMap<_, _> = (1..=11).map(|id| (id, owned(id))).collect();
        catalog.get_mut(&11).unwrap().kind = "tool".into();
        catalog.get_mut(&10).unwrap().launch.clear();
        local.games[8].state = InstallState::Downloading;
        local.games[7].install_dir = PathBuf::new();
        h.record(10, 1, 1000);
        h.record(10, 1, 100);
        h.record(11, 2, 200);
        let ids = |account| choose(&local, &catalog, &h, account, &BTreeSet::from([7]), |g| g.last_played.unwrap())
            .into_iter().map(|g| g.id).collect::<Vec<_>>();
        assert_eq!(ids(10), [1, 6, 5, 4, 3]);
        assert_eq!(ids(11), [2, 6, 5, 4, 3]);
        assert!(choose(&local, &catalog, &h, 12, &BTreeSet::new(), |_| 0).is_empty());
    }

    #[test]
    fn recent_title_uses_the_library_name_for_placeholder_manifests() {
        let mut local = local::LocalState::default();
        local.games = (1..=3).map(installed).collect();
        local.games[0].name = "appid_1".into();
        local.games[2].name = "appid_3".into();
        let mut catalog: BTreeMap<_, _> = (1..=3).map(|id| (id, owned(id))).collect();
        catalog.get_mut(&1).unwrap().name = "Rocket League".into();
        catalog.get_mut(&2).unwrap().name = "appid_2".into();
        let list = choose(&local, &catalog, &History::default(), 1, &BTreeSet::new(), |g| g.last_played.unwrap());
        assert_eq!(list.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Game-2", "Rocket League"]);
    }

    #[test]
    fn recent_argument_is_a_single_nonzero_game_id() {
        for arg in ["--play-recent=0", "--play-recent=-1", "--play-recent=12 34", "--play-recent=4294967296",
                    "--play-recent=22/foo", "--play-recent=", "--play-recent=1 --demo"] {
            assert_eq!(crate::links::recent_game(arg), None);
            assert!(!crate::links::is_allowed_payload(arg));
        }
        assert_eq!(crate::links::recent_game("--play-recent=999"), Some(999));
        assert!(crate::links::is_allowed_payload("--play-recent=999"));
    }

    #[test]
    fn game_shortcut_sends_one_launch_and_never_toggles_a_running_game_or_download() {
        let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let theme = ui::Theme::default();
        let mut registry = extensions::Registry::default();
        let mut actions = Vec::new();
        let mut lib = Library::default();
        let mut ls = local::LocalState::default();
        ls.games.push(installed(17));
        let mut state = client::State::default();
        state.apps = Some(BTreeMap::new());
        let mut play = |s: &client::State| {
            let mut ctx = extensions::Ctx::new(s, &ls, &theme, 1.0, &client, &mut registry, &mut actions);
            play_checked(&mut lib, &mut ctx, 17)
        };
        assert!(!play(&state));
        state.apps = Some(BTreeMap::from([(17, owned(17))]));
        state.playing = Some(17);
        assert!(!play(&state));
        state.playing = None;
        state.download_queue.push(17);
        assert!(!play(&state));
        state.download_queue.clear();
        assert!(commands.try_recv().is_err());
        assert!(play(&state));
        assert!(matches!(commands.try_recv(), Ok(client::Command::Launch { app_id: 17, .. })));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    #[ignore = "read-only smoke test on a PC with cached profiles"]
    fn recent_local_profiles_smoke() {
        let mut local = local::load(None).unwrap();
        let mut count = 0;
        for a in client::store::load() {
            let Some(cache) = client::offline::load_account(a.steam_id) else { continue };
            let owned = cache.apps.into_iter().map(|g| (g.app_id, g)).collect();
            crate::profile_activity::select(&mut local, a.steam_id);
            let list = choose(&local, &owned, &History::default(), a.steam_id, &BTreeSet::new(),
                |g| g.last_played.unwrap_or_default());
            println!("installed recent = {}, with game icon = {}", list.len(),
                list.iter().filter(|g| g.icon.is_some() || g.exe_icon.is_some()).count());
            assert!(list.len() <= LIMIT);
            assert!(list.iter().all(|g| crate::profile_titles::useful_name(&g.name)));
            count += list.len();
        }
        assert!(count > 0);
    }
}
