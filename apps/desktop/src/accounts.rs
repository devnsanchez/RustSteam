//! Desktop account manager. Steam metadata is a hint, never a saved login.
//! All sign-ins use the normal client commands and its own credential store.
use crate::{
    app::SteamApp,
    profile_activity::{self, Activity},
};
use client::{Command, SavedAccount, state::Phase};
use egui::{Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Stroke, Ui, pos2, vec2};
use i18n::t;
use model::LocalAccount;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc;
use ui::{Theme, icons, widgets as w};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Choices {
    aliases: HashMap<u64, String>,
    pinned: BTreeSet<u64>,
}

#[derive(Default)]
struct Details {
    history: Activity,
    library: Vec<u32>,
    avatar: Option<String>,
}

#[derive(Default)]
pub(crate) struct Manager {
    open: bool,
    selected: Option<u64>,
    filter: String,
    library_tab: bool,
    details: HashMap<u64, Details>,
    art: HashMap<u32, Option<String>>,
    titles: HashMap<u32, String>,
    loading: Option<mpsc::Receiver<LocalData>>,
    confirm: Option<Action>,
    pending: Option<Target>,
    edit: Option<String>,
    copied_until: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Saved(u64),
    Form(Option<u64>),
}

#[derive(Clone, Copy)]
enum Action {
    Login(Target),
    Forget(u64),
}

enum LocalData {
    Titles(HashMap<u32, String>),
    User(u64, Activity, Option<Vec<u8>>, HashMap<u32, String>),
}

struct Profile {
    id: u64,
    name: String,
    remembered: bool,
    last_login: Option<u64>,
    active: bool,
}

fn profiles(
    saved: &[SavedAccount],
    local: &[LocalAccount],
    current: u64,
    choices: &Choices,
) -> Vec<Profile> {
    let mut list = Vec::new();
    let mut seen = BTreeSet::new();
    for id in saved
        .iter()
        .map(|s| s.steam_id)
        .chain(local.iter().map(|s| s.steam_id))
    {
        if id == 0 || !seen.insert(id) {
            continue;
        }
        let native = saved.iter().find(|a| a.steam_id == id);
        let steam = local.iter().find(|a| a.steam_id == id);
        let name = native
            .map(|s| s.persona_name.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                steam
                    .map(|s| s.persona_name.trim())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(t!("Steam profile"))
            .replace(['\n', '\r', '\t'], " ");
        list.push(Profile {
            id,
            name,
            remembered: native.is_some(),
            active: current == id,
            last_login: steam.and_then(|s| s.last_login).filter(|&ts| ts > 0),
        });
    }
    list.sort_by_key(|p| {
        (
            !p.active,
            !choices.pinned.contains(&p.id),
            !p.remembered,
            std::cmp::Reverse(p.last_login),
        )
    });
    list
}

impl Profile {
    fn display<'a>(&'a self, choices: &'a Choices) -> &'a str {
        choices
            .aliases
            .get(&self.id)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
    fn status(&self) -> &'static str {
        if self.active {
            t!("Signed in here")
        } else if self.remembered {
            t!("Remembered")
        } else {
            t!("Steam profile")
        }
    }
}

pub(crate) fn available(app: &SteamApp) -> bool {
    !app.saved.is_empty()
        || (!app.bigpicture.active && app.local.accounts.iter().any(|a| a.steam_id != 0))
}

pub(crate) fn open(app: &mut SteamApp) {
    if app.demo {
        app.toast(0.0, t!("My accounts"), t!("Sign in to RustSteam"));
        return;
    }
    app.accounts = Manager {
        open: true,
        selected: Some(app.state.steam_id),
        ..Default::default()
    };
}

pub(crate) fn after_logout(app: &mut SteamApp, reason: &str) {
    let target = app.accounts.pending.take();
    app.accounts = Manager::default();
    app.login = Default::default();
    if reason == "Logged out" {
        app.state.last_error = None;
        if let Some(target) = target {
            start(app, target);
        }
    }
}

/// Saving the queue failed before logout. A later sign-out must not sign in
/// to the target of this failed switch.
pub(crate) fn switch_failed(app: &mut SteamApp) {
    if app.accounts.pending.take().is_some() {
        app.accounts.open = false;
    }
}

fn start(app: &mut SteamApp, target: Target) {
    app.state.last_error = None;
    app.login = Default::default();
    let id = match target {
        Target::Saved(id) => {
            if let Some(a) = app.saved.iter().find(|a| a.steam_id == id) {
                let account = a.account_name.clone();
                app.login.signing_in = Some(account.clone());
                app.login.submitted = true;
                app.client.send(Command::LoginSaved { account });
                app.accounts.selected = Some(id);
                return;
            }
            Some(id)
        }
        Target::Form(id) => id,
    };
    app.accounts.selected = id;
    app.login.adding = true;
    if let Some(id) = id {
        if let Some(name) = app
            .saved
            .iter()
            .find(|a| a.steam_id == id)
            .map(|a| &a.account_name)
            .or_else(|| {
                app.local
                    .accounts
                    .iter()
                    .find(|a| a.steam_id == id)
                    .map(|a| &a.account_name)
            })
        {
            app.login.account = name.clone();
        }
    }
}

fn block_reason(state: &client::State) -> Option<&'static str> {
    if state.playing.is_some()
        || state.launching.is_some()
        || !state.cloud_syncing.is_empty()
        || !state.moving.is_empty()
        || !state.backing_up.is_empty()
        || state.restoring.is_some()
        // Standalone file verification is not a resumable download.
        || state.downloads.values().any(model::DownloadStatus::verifying)
    {
        Some(t!("Wait for the game or file transfer to finish."))
    } else {
        None
    }
}

#[cfg(windows)]
pub(crate) fn pilot_switching(app: &SteamApp) -> bool {
    app.accounts.pending.is_some() || app.links.waiting()
        || app.login.signing_in.is_some() || app.login.submitted
}

#[cfg(windows)]
pub(crate) fn pilot_busy(app: &SteamApp) -> bool {
    block_reason(&app.state).is_some() || pilot_switching(app)
}

#[cfg(windows)]
pub(crate) fn pilot_accounts(app: &SteamApp) -> serde_json::Value {
    let c = &app.prefs.profile_choices;
    let items = profiles(&app.saved, &app.local.accounts, app.state.steam_id, c)
        .into_iter().map(|p| serde_json::json!({
            "steam_id": p.id.to_string(), "name": p.display(c), "saved": p.remembered,
            "active": p.active, "pinned": c.pinned.contains(&p.id)
        })).collect::<Vec<_>>();
    serde_json::json!({"items":items})
}

#[cfg(windows)]
pub(crate) fn pilot_change(app: &mut SteamApp, action: &str, id: u64, args: &serde_json::Value) -> Result<(), String> {
    if id == 0 { return Err("SteamID incorrect".into()); }
    let saved = app.saved.iter().any(|a| a.steam_id == id);
    if !saved && !app.local.accounts.iter().any(|a| a.steam_id == id) && id != app.state.steam_id {
        return Err("Profil inconnu".into());
    }
    let choices = &mut app.prefs.profile_choices;
    match action {
        "accounts.alias" => {
            let alias = args["alias"].as_str().ok_or("Alias manquant")?.trim();
            if alias.chars().count() > 28 || alias.chars().any(char::is_control) { return Err("Alias invalide".into()); }
            if alias.is_empty() { choices.aliases.remove(&id); }
            else { choices.aliases.insert(id, alias.into()); }
        }
        "accounts.pin" => {
            if args["enabled"].as_bool().ok_or("État manquant")? { choices.pinned.insert(id); }
            else { choices.pinned.remove(&id); }
        }
        "accounts.switch" | "accounts.logout" | "accounts.online" => {
            if !matches!(app.state.phase, Phase::LoggedIn | Phase::LoggedOut) || pilot_busy(app) {
                return Err("Session occupée, authentification ou opération en cours".into());
            }
            if action == "accounts.switch" {
                if !saved || id == app.state.steam_id { return Err("Profil non mémorisé ou déjà actif".into()); }
                apply(app, Action::Login(Target::Saved(id)));
            } else {
                if app.state.phase != Phase::LoggedIn || app.state.steam_id != id { return Err("Compte inactif".into()); }
                if action == "accounts.logout" {
                    app.client.send(Command::LogOut);
                } else {
                    if has_downloads(&app.state) { return Err("Téléchargements en cours".into()); }
                    app.client.send(if args["enabled"].as_bool().ok_or("État manquant")? { Command::GoOnline } else { Command::GoOffline });
                }
            }
        }
        _ => return Err("Action de profil inconnue".into()),
    }
    Ok(())
}

fn has_downloads(state: &client::State) -> bool {
    use model::DownloadPhase::{Done, Failed, Verifying};
    !state.download_queue.is_empty()
        || state
            .downloads
            .values()
            .any(|d| !matches!(d.phase, Done | Failed | Verifying))
}

fn apply(app: &mut SteamApp, action: Action) {
    app.accounts.confirm = None;
    if app.links.waiting() {
        return;
    }
    match action {
        Action::Login(target) if app.state.phase == Phase::LoggedIn => {
            if block_reason(&app.state).is_some() || app.accounts.pending.is_some() {
                return;
            }
            app.accounts.pending = Some(target);
            app.client.send(Command::LogOut);
        }
        Action::Login(target) => start(app, target),
        Action::Forget(id) => {
            if app.state.steam_id == id {
                return;
            }
            if let Some(a) = app.saved.iter().find(|a| a.steam_id == id) {
                client::store::remove(&a.account_name);
                app.accounts.details.clear();
                app.accounts.loading = None;
                app.accounts.titles.clear();
                if app.prefs.auto_login.as_ref() == Some(&a.account_name) {
                    app.prefs.auto_login = None;
                }
                app.saved = client::store::load();
            }
        }
    }
}

fn load_details(app: &mut SteamApp, ctx: &egui::Context, list: &[Profile]) {
    let m = &mut app.accounts;
    if m.loading.is_none() {
        let ids: Vec<_> = list
            .iter()
            .map(|p| (p.id, p.remembered))
            .filter(|(id, _)| !m.details.contains_key(id))
            .collect();
        if ids.is_empty() || app.local.steam_root.as_os_str().is_empty() {
            return;
        }
        let root = app.local.steam_root.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        m.loading = Some(rx);
        app._rt.spawn_blocking(move || {
            if tx
                .send(LocalData::Titles(crate::profile_titles::read(&root)))
                .is_err()
            {
                return;
            }
            for (id, remembered) in ids {
                if tx
                    .send(LocalData::User(
                        id,
                        profile_activity::read(&root, id),
                        profile_activity::avatar(&root, id),
                        if remembered {
                            crate::profile_titles::library(id)
                        } else {
                            HashMap::new()
                        },
                    ))
                    .is_err()
                {
                    break;
                }
            }
            drop(tx);
            ctx.request_repaint();
        });
    }
    if let Some(rx) = &m.loading {
        loop {
            match rx.try_recv() {
                Ok(LocalData::Titles(titles)) => m.titles = titles,
                Ok(LocalData::User(id, history, bytes, games)) => {
                    let mut library: Vec<_> = games.keys().copied().collect();
                    library.sort_by_cached_key(|id| games[id].to_lowercase());
                    m.titles.extend(games);
                    let avatar = bytes.map(|bytes| {
                        let uri = format!("bytes://ruststeam/profile/{id}.png");
                        ctx.forget_image(&uri);
                        ctx.include_bytes(uri.clone(), bytes);
                        uri
                    });
                    m.details.insert(
                        id,
                        Details {
                            history,
                            avatar,
                            library,
                        },
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    m.loading = None;
                    ctx.request_repaint();
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
}

fn photo(ui: &Ui, t: &Theme, m: &Manager, profile: &Profile, rect: Rect) {
    let rounding = CornerRadius::same(if t.steam_desktop() { 1 } else if rect.width() > 50.0 { 14 } else { 8 });
    let rect = if t.steam_desktop() {
        let edge = if profile.active { t.in_game } else if profile.remembered { t.online } else { t.text_faint };
        ui.painter().rect_filled(rect, rounding, edge);
        rect.shrink(1.0)
    } else {
        rect
    };
    let uri = m.details.get(&profile.id).and_then(|d| d.avatar.as_deref());
    if uri.is_some_and(|url| w::paint_cover(ui, rect, url, rounding)) {
        return;
    }
    ui.painter()
        .rect_filled(rect, rounding, w::mix(t.raised, t.accent, 0.22));
    let initial = profile
        .name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        w::font_semibold(rect.width() * 0.43),
        t.text,
    );
}

fn line(ui: &Ui, rect: Rect, s: &str, font: egui::FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font, color);
    job.wrap.max_width = rect.width().max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        rect.left_center() - vec2(0.0, galley.size().y * 0.5),
        galley,
        color,
    );
}

fn rows(app: &mut SteamApp, ui: &mut Ui, t: &Theme, list: &[&Profile], h: f32) {
    let m = &mut app.accounts;
    let choices = &app.prefs.profile_choices;
    egui::ScrollArea::vertical()
        .id_salt("profiles")
        .auto_shrink([false, false])
        .max_height(h)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for &p in list {
                let on = Some(p.id) == m.selected;
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 5.0, 52.0), Sense::click());
                let hover = resp.hovered() || resp.has_focus();
                let bg = if on {
                    w::mix(t.surface, t.accent, 0.15)
                } else if hover {
                    t.surface_hover
                } else {
                    t.surface
                };
                if t.steam_desktop() {
                    if on {
                        w::gradient_rounded(ui.painter(), r, w::mix(t.surface, t.accent, 0.32),
                            w::mix(t.surface, t.accent, 0.12), true, CornerRadius::same(2));
                        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 0, t.accent);
                    } else if hover {
                        ui.painter().rect_filled(r, 2, t.surface_hover);
                    }
                } else {
                    ui.painter().rect_filled(r, t.corner(), bg);
                }
                if resp.has_focus() || (!t.steam_desktop() && (on || hover)) {
                    ui.painter().rect_stroke(
                        r,
                        t.corner(),
                        Stroke::new(1.1, if resp.has_focus() { t.text } else if on { t.accent } else { t.border }),
                        egui::StrokeKind::Inside,
                    );
                }
                let pic = Rect::from_min_size(r.min + vec2(9.0, 8.0), vec2(36.0, 36.0));
                photo(ui, t, m, p, pic);
                let name =
                    Rect::from_min_size(r.min + vec2(56.0, 6.0), vec2(r.width() - 86.0, 20.0));
                line(ui, name, p.display(choices), w::font_semibold(14.5), t.text);
                let sub = format!("{}  ·  #{:04}", p.status(), p.id % 10000);
                resp.widget_info(|| egui::WidgetInfo::selected(
                    egui::Role::ListBoxOption, ui.is_enabled(), on, format!("{}  {sub}", p.display(choices)),
                ));
                line(
                    ui,
                    Rect::from_min_size(name.min + vec2(0.0, 19.5), vec2(r.width() - 62.0, 18.0)),
                    &sub,
                    w::font(12.0),
                    if p.active {
                        t.play
                    } else if p.remembered {
                        if t.steam_desktop() { t.online } else { t.accent }
                    } else {
                        t.text_dim
                    },
                );
                if choices.pinned.contains(&p.id) {
                    ui.painter().text(
                        r.right_center() - vec2(18.0, 6.0),
                        Align2::CENTER_CENTER,
                        icons::STAR,
                        w::font(16.0),
                        t.accent,
                    );
                }
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    m.selected = Some(p.id);
                    m.library_tab = false;
                    m.confirm = None;
                    m.edit = None;
                    m.copied_until = 0.0;
                }
            }
            if list.is_empty() {
                ui.label(w::text(t!("No matching profile"), 14.0, t.text_dim));
            }
        });
}

fn header_art(root: &std::path::Path, id: u32) -> Option<String> {
    let dir = root
        .join("appcache")
        .join("librarycache")
        .join(id.to_string());
    let mut paths = vec![dir.clone()];
    for entry in std::fs::read_dir(&dir).ok()?.flatten().take(64) {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            paths.push(entry.path());
        }
    }
    for file in ["library_header.jpg", "header.jpg", "library_hero.jpg"] {
        for d in &paths {
            let path = d.join(file);
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 4 << 20)
            {
                return Some(crate::local_art::uri(&path));
            }
        }
    }
    None
}

fn game_name(app: &SteamApp, id: u32) -> Option<&str> {
    app.local
        .games
        .iter()
        .find(|g| g.app_id == id)
        .map(|g| g.name.as_str())
        .filter(|n| crate::profile_titles::useful_name(n))
        .or_else(|| {
            app.accounts
                .titles
                .get(&id)
                .map(String::as_str)
                .filter(|n| crate::profile_titles::useful_name(n))
        })
        .or_else(|| app.state.app_name(id))
}

fn matches_game(app: &SteamApp, id: u32, query: &str) -> bool {
    id.to_string() == query || game_name(app, id).is_some_and(|n| n.to_lowercase().contains(query))
}

fn matches(app: &SteamApp, p: &Profile, query: &str) -> bool {
    query.is_empty()
        || p.display(&app.prefs.profile_choices)
            .to_lowercase()
            .contains(query)
        || p.name.to_lowercase().contains(query)
        || p.id.to_string().contains(query)
        || app.accounts.details.get(&p.id).is_some_and(|d| {
            d.history
                .recent
                .iter()
                .any(|&(id, _, _)| matches_game(app, id, query))
                || d.library.iter().any(|&id| matches_game(app, id, query))
        })
}

fn activity(app: &mut SteamApp, ui: &mut Ui, t: &Theme, p: &Profile, query: &str, h: f32) {
    let Some(d) = app.accounts.details.get(&p.id) else {
        if app.accounts.loading.is_some() {
            ui.spinner();
        } else {
            ui.label(w::text(t!("No local history"), 13.0, t.text_dim));
        }
        return;
    };
    if d.history.count == 0 && d.library.is_empty() {
        ui.label(w::text(t!("No local history"), 13.0, t.text_dim));
        return;
    }
    let history_match = !query.is_empty()
        && d.history
            .recent
            .iter()
            .any(|&(id, _, _)| matches_game(app, id, query));
    let library_match =
        !query.is_empty() && d.library.iter().any(|&id| matches_game(app, id, query));
    let has_game_query = history_match || library_match;
    let has_history = d.history.count > 0 && (!has_game_query || history_match);
    let has_library = p.remembered && !d.library.is_empty() && (!has_game_query || library_match);
    let mut library = has_library && (app.accounts.library_tab || !has_history);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        if has_history && has_library {
            if w::chip(ui, t, t!("Activity"), !library)
                .on_hover_text(t!("Local history may include apps or shared games."))
                .clicked()
            {
                library = false;
            }
            if w::chip(ui, t, t!("Library"), library)
                .on_hover_text(t!("Cached RustSteam library"))
                .clicked()
            {
                library = true;
            }
            app.accounts.library_tab = library;
        } else {
            ui.label(w::text_semibold(
                if library {
                    t!("Cached RustSteam library")
                } else {
                    t!("Local activity")
                },
                14.0,
                t.text,
            ))
            .on_hover_text(t!("Local history may include apps or shared games."));
        }
        let count = if library {
            d.library.len()
        } else {
            d.history.count
        };
        let summary = if library || ui.available_width() < 150.0 {
            t!("{n} titles", n = count)
        } else {
            format!(
                "{}  ·  {}",
                t!("{n} titles", n = count),
                ui::playtime(d.history.minutes)
            )
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(w::text_medium(summary, 12.5, t.text_dim));
        });
    });
    ui.add_space(3.0);
    let mut ids = if library {
        let played: HashMap<_, _> = d.history.recent.iter().map(|&row| (row.0, row)).collect();
        d.library
            .iter()
            .map(|&id| played.get(&id).copied().unwrap_or((id, 0, 0)))
            .collect()
    } else {
        d.history.recent.clone()
    };
    if has_game_query {
        ids.retain(|&(id, _, _)| matches_game(app, id, query));
    }
    if !library {
        ids.sort_by_key(|&(id, _, _)| game_name(app, id).is_none());
    }
    egui::ScrollArea::vertical()
        .id_salt(("activity", p.id, query, library))
        .auto_shrink([false, false])
        .max_height(h.max(43.0))
        .show_rows(ui, 43.0, ids.len(), |ui, range| {
            for i in range {
                let (id, ts, minutes) = ids[i];
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 8.0, 43.0), Sense::hover());
                let pic = Rect::from_min_size(r.min + vec2(0.0, 3.0), vec2(76.0, 37.0));
                let url = app
                    .accounts
                    .art
                    .entry(id)
                    .or_insert_with(|| header_art(&app.local.steam_root, id));
                if !url
                    .as_deref()
                    .is_some_and(|uri| w::paint_cover(ui, pic, uri, CornerRadius::same(5)))
                {
                    ui.painter().rect_filled(pic, 5, t.raised);
                    ui.painter().text(
                        pic.center(),
                        Align2::CENTER_CENTER,
                        icons::CONTROLLER,
                        w::font(19.0),
                        t.text_dim,
                    );
                }
                let name = game_name(app, id)
                    .map(String::from)
                    .unwrap_or_else(|| format!("AppID {id}"));
                let title =
                    Rect::from_min_size(r.min + vec2(87.0, 2.0), vec2(r.width() - 160.0, 20.0));
                line(ui, title, &name, w::font_medium(13.5), t.text);
                let date = if ts > 0 {
                    ui::date(ts)
                } else {
                    format!("AppID {id}")
                };
                line(
                    ui,
                    title.translate(vec2(0.0, 18.0)),
                    &date,
                    w::font(12.0),
                    t.text_dim,
                );
                ui.painter().text(
                    r.right_center(),
                    Align2::RIGHT_CENTER,
                    if library && minutes == 0 {
                        String::new()
                    } else {
                        ui::playtime(minutes)
                    },
                    w::font_medium(12.5),
                    t.text_dim,
                );
            }
        });
}

fn profile_header(app: &mut SteamApp, ui: &mut Ui, t: &Theme, p: &Profile) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 73.0), Sense::hover());
    photo(
        ui,
        t,
        &app.accounts,
        p,
        Rect::from_min_size(r.min, vec2(68.0, 68.0)),
    );
    let choices = &mut app.prefs.profile_choices;
    let mut buttons = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(
                r.right_top() - vec2(69.0, 0.0),
                vec2(69.0, 30.0),
            ))
            .layout(Layout::right_to_left(Align::Center)),
    );
    buttons.spacing_mut().item_spacing.x = 2.0;
    let pinned = choices.pinned.contains(&p.id);
    let star_tip = if pinned {
        t!("Remove from favorites")
    } else {
        t!("Favorite")
    };
    if w::icon_button(&mut buttons, t, icons::STAR, star_tip, pinned, 0).clicked() {
        if pinned {
            choices.pinned.remove(&p.id);
        } else {
            choices.pinned.insert(p.id);
        }
    }
    if w::icon_button(
        &mut buttons,
        t,
        icons::TAG,
        t!("Local nickname"),
        app.accounts.edit.is_some(),
        0,
    )
    .clicked()
    {
        app.accounts.edit = if app.accounts.edit.is_some() {
            None
        } else {
            Some(choices.aliases.get(&p.id).cloned().unwrap_or_default())
        };
    }
    let top = Rect::from_min_size(r.min + vec2(82.0, 0.0), vec2(r.width() - 154.0, 29.0));
    line(ui, top, p.display(choices), w::font_semibold(21.0), t.text);
    let sub = Rect::from_min_size(r.min + vec2(82.0, 29.0), vec2(r.width() - 82.0, 18.0));
    let detail = if choices.aliases.contains_key(&p.id) {
        format!("{}  ·  {}", p.status(), p.name)
    } else {
        p.status().to_owned()
    };
    line(
        ui,
        sub,
        &detail,
        w::font_medium(13.0),
        if p.active { t.play } else { t.text_dim },
    );
    let id_line = sub.translate(vec2(0.0, 21.0));
    let now = ui.input(|i| i.time);
    let copied = now < app.accounts.copied_until;
    let label = if copied {
        format!("{}  {}", icons::CHECK, t!("SteamID copied"))
    } else {
        format!("SteamID  {}   {}", p.id, icons::COPY)
    };
    let click = ui
        .interact(
            id_line,
            ui.make_persistent_id(("copy-profile", p.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t!("Copy SteamID"));
    line(
        ui,
        id_line,
        &label,
        w::font(12.5),
        if click.hovered() || copied {
            t.accent
        } else {
            t.text_dim
        },
    );
    if click.clicked() {
        ui.ctx().copy_text(p.id.to_string());
        app.accounts.copied_until = now + 1.8;
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(2));
    }
}

fn details(app: &mut SteamApp, ui: &mut Ui, t: &Theme, p: &Profile, query: &str) -> Option<Action> {
    let mut action = None;
    profile_header(app, ui, t, p);
    if let Some(edit) = &mut app.accounts.edit {
        let mut save = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(edit)
                    .hint_text(t!("Nickname on this PC"))
                    .char_limit(28)
                    .desired_width((ui.available_width() - 109.0).max(64.0)),
            );
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                save = true;
            }
            save |= w::button(ui, t, None, t!("Save"), w::Kind::Primary, w::Size::Sm).clicked();
        });
        if save {
            let alias = edit.trim();
            if alias.is_empty() {
                app.prefs.profile_choices.aliases.remove(&p.id);
            } else {
                app.prefs
                    .profile_choices
                    .aliases
                    .insert(p.id, alias.to_string());
            }
            app.accounts.edit = None;
        }
    } else if let Some(ts) = p.last_login {
        ui.add_space(1.0);
        ui.horizontal(|ui| {
            ui.label(w::text(
                format!("{}  {}", icons::CALENDAR, t!("Last Steam sign-in")),
                12.5,
                t.text_dim,
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(w::text_medium(ui::date(ts), 12.5, t.text));
            });
        });
        ui.add_space(4.0);
    }
    ui.add_space(4.0);
    let area = ui.available_rect_before_wrap();
    let buttons_h = if app.links.waiting() {
        55.0
    } else if p.remembered && !p.active {
        80.0
    } else {
        44.0
    };
    let bottom = area.bottom() - buttons_h;
    let mut info = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                area.min,
                pos2(area.right(), bottom - 9.0),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    info.set_clip_rect(info.max_rect().intersect(ui.clip_rect()));
    activity(app, &mut info, t, p, query, bottom - area.top() - 39.0);

    let mut controls = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(pos2(area.left(), bottom), area.max))
            .layout(Layout::top_down(Align::Min)),
    );
    let ui = &mut controls;
    if app.links.waiting() {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(w::text(icons::INFO, 18.0, t.accent));
            ui.label(w::text(
                t!("Quit the other copy of RustSteam to sign in here."),
                13.5,
                t.text,
            ));
        });
        return None;
    }
    let label = if p.active {
        t!("Close")
    } else if p.remembered {
        t!("Switch to this account")
    } else {
        t!("Sign in to RustSteam")
    };
    let icon = if p.active {
        icons::CHECK
    } else {
        icons::ARROW_RIGHT
    };
    let width = ui.available_width();
    if crate::login::account_action(ui, t, &format!("{label}   {icon}"), width, 41.0).clicked() {
        if p.active {
            app.accounts.open = false;
        } else if p.remembered {
            action = Some(Action::Login(Target::Saved(p.id)));
        } else {
            action = Some(Action::Login(Target::Form(Some(p.id))));
        }
    }
    if p.remembered && !p.active {
        ui.horizontal(|ui| {
            if w::button(
                ui,
                t,
                Some(icons::KEY),
                t!("Sign in again"),
                w::Kind::Ghost,
                w::Size::Sm,
            )
            .clicked()
            {
                action = Some(Action::Login(Target::Form(Some(p.id))));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if w::icon_button(ui, t, icons::TRASH, t!("Forget login"), false, 0).clicked() {
                    action = Some(Action::Forget(p.id));
                }
            });
        });
    }
    action
}

fn confirmation(app: &mut SteamApp, ui: &mut Ui, t: &Theme, action: Action, list: &[Profile]) {
    ui.add_space(16.0);
    let (title, id, button, kind) = match action {
        Action::Forget(id) => (
            t!("Forget this login?"),
            Some(id),
            t!("Forget login"),
            w::Kind::Danger,
        ),
        Action::Login(target) => {
            let id = match target {
                Target::Form(id) => id,
                Target::Saved(id) => Some(id),
            };
            (
                t!("End this session and continue?"),
                id,
                t!("Continue"),
                w::Kind::Primary,
            )
        }
    };
    ui.label(w::text_semibold(title, 19.0, t.text));
    ui.add_space(12.0);
    if let Some(p) = list.iter().find(|p| Some(p.id) == id) {
        ui.label(w::text_medium(
            format!(
                "{}  ·  #{:04}",
                p.display(&app.prefs.profile_choices),
                p.id % 10000
            ),
            16.0,
            t.accent,
        ));
    } else {
        ui.label(w::text_medium(t!("Add account"), 16.0, t.accent));
    }
    ui.add_space(10.0);
    let block = if matches!(action, Action::Forget(_)) {
        ui.label(w::text(t!("This removes the saved sign-in from RustSteam. The Steam profile and games stay on this PC."),14.0,t.text_dim));
        None
    } else {
        block_reason(&app.state)
    };
    if let Some(reason) = block {
        ui.label(w::text(reason, 14.0, t.away));
    } else if matches!(action, Action::Login(_)) && has_downloads(&app.state) {
        ui.add(egui::Label::new(w::text(
            t!("RustSteam will automatically pause downloads and save the queue for the current account."),
            14.0,
            t.text_dim,
        )).wrap());
    }
    ui.add_space(20.0);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled_ui(block.is_none(), |ui| {
                w::button(ui, t, None, button, kind, w::Size::Md)
            })
            .inner
            .clicked()
        {
            apply(app, action);
        }
        if w::button(ui, t, None, t!("Cancel"), w::Kind::Secondary, w::Size::Md).clicked() {
            app.accounts.confirm = None;
        }
    });
}

fn picker(app: &mut SteamApp, ui: &mut Ui, t: &Theme, logged_in: bool, h: f32) {
    let list = profiles(
        &app.saved,
        &app.local.accounts,
        app.state.steam_id,
        &app.prefs.profile_choices,
    );
    load_details(app, ui.ctx(), &list);
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(w::text_bold(
            if logged_in {
                t!("My accounts")
            } else {
                t!("Who's playing?")
            },
            25.0,
            t.text,
        ));
        ui.label(w::text_medium(
            if app.accounts.filter.trim().is_empty() {
                format!("  {}", list.len())
            } else {
                format!(
                    "  {} / {}",
                    list.iter()
                        .filter(|p| matches(app, p, &app.accounts.filter.trim().to_lowercase()))
                        .count(),
                    list.len()
                )
            },
            16.0,
            t.text_dim,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if logged_in && w::icon_button(ui, t, icons::X, t!("Close"), false, 0).clicked() {
                app.accounts.open = false;
            }
            if !app.links.waiting()
                && w::button(
                    ui,
                    t,
                    Some(icons::PLUS),
                    t!("Add account"),
                    w::Kind::Secondary,
                    w::Size::Md,
                )
                .clicked()
            {
                action = Some(Action::Login(Target::Form(None)));
            }
            if w::icon_button(ui, t, icons::REFRESH, t!("Refresh"), false, 0).clicked() {
                app.saved = client::store::load();
                if let Ok(accounts) = local::accounts(&app.local.steam_root) {
                    app.local.accounts = accounts;
                }
                app.accounts.loading = None;
                app.accounts.details.clear();
                app.accounts.art.clear();
                app.accounts.confirm = None;
            }
        });
    });
    ui.add_space(10.0);
    let y = ui.cursor().top();
    if let Some(message) = client::store::warning() {
        ui.add(egui::Label::new(w::text(i18n::tr_dyn(message), 13.0, t.away)).wrap());
        ui.add_space(6.0);
    }
    let h = (h - (ui.cursor().top() - y)).max(0.0);
    let width = ui.available_width();
    let left_w = (width * 0.389).min(335.0);
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(r.min, vec2(left_w, h)))
            .layout(Layout::top_down(Align::Min)),
    );
    let search = left.add(
        egui::TextEdit::singleline(&mut app.accounts.filter)
            .hint_text(format!(
                "{}   {}",
                icons::SEARCH,
                t!("Profile, game or SteamID")
            ))
            .font(w::font(13.5))
            .margin(vec2(10.0, 8.0))
            .char_limit(80)
            .desired_width(f32::INFINITY),
    );
    if search.changed() {
        app.accounts.confirm = None;
        app.accounts.edit = None;
        app.accounts.library_tab = false;
    }
    left.add_space(6.0);
    let query = app.accounts.filter.trim().to_lowercase();
    let visible: Vec<_> = list.iter().filter(|p| matches(app, p, &query)).collect();
    if !visible.iter().any(|p| Some(p.id) == app.accounts.selected) {
        app.accounts.selected = visible.first().map(|p| p.id);
        app.accounts.edit = None;
        app.accounts.confirm = None;
    }
    let rows_h = left.available_height();
    rows(app, &mut left, t, &visible, rows_h);
    let card = Rect::from_min_max(pos2(r.left() + left_w + 15.0, r.top()), r.max);
    if t.steam_desktop() {
        w::gradient_rounded(ui.painter(), card, w::mix(t.surface, t.online, 0.10),
            t.surface, false, CornerRadius::same(3));
    } else {
        ui.painter().rect_filled(card, t.corner(), t.surface);
    }
    let inner = card.shrink(18.0);
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    right.set_clip_rect(card.intersect(ui.clip_rect()));
    if let Some(confirm) = app.accounts.confirm {
        confirmation(app, &mut right, t, confirm, &list);
    } else if let Some(p) = visible.iter().find(|p| Some(p.id) == app.accounts.selected) {
        action = action.or_else(|| details(app, &mut right, t, p, &query));
    } else {
        right.centered_and_justified(|ui| {
            ui.label(w::text(t!("Select a profile"), 15.0, t.text_dim));
        });
    }
    ui.add_space(9.0);
    ui.horizontal(|ui| {
        let mut ask = app.prefs.ask_account;
        ui.add(crate::builtin::settings::toggle(&mut ask));
        if ui
            .add(
                egui::Label::new(w::text(t!("Choose on startup"), 13.0, t.text_dim))
                    .sense(Sense::click()),
            )
            .clicked()
        {
            ask = !ask;
        }
        if ask != app.prefs.ask_account {
            app.prefs.ask_account = ask;
            app.shared_flags().lock().unwrap().ask_account = ask;
        }
        if !logged_in
            && let Some(error) = &app.state.last_error
            && error != "Login cancelled"
        {
            ui.add(egui::Label::new(w::text(i18n::tr_dyn(error), 12.5, t.danger)).truncate())
                .on_hover_text(i18n::tr_dyn(error));
        }
    });
    if let Some(action) = action {
        if logged_in || matches!(action, Action::Forget(_)) {
            app.accounts.confirm = Some(action);
        } else {
            apply(app, action);
        }
    }
}

pub(crate) fn login_picker(app: &mut SteamApp, ui: &mut Ui, t: &Theme) {
    let h = (ui.available_height() - 101.0).clamp(345.0, 465.0);
    egui::ScrollArea::vertical()
        .id_salt("account-window")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            picker(app, ui, t, false, h);
        });
}

// A modal remembers the height of its last frame. After the small
// switching spinner, a ScrollArea with only max_height would inherit
// a 64-point viewport and clip both columns. Size the viewport from
// the window, keeping scrollbars for genuinely small windows only.
fn accounts_modal(
    ctx: &egui::Context,
    pending: Option<&str>,
    t: &Theme,
    content: impl FnOnce(&mut Ui, f32),
) -> bool {
    let avail = ctx.content_rect().size();
    let width = (avail.x - 74.0).clamp(150.0, 800.0);
    let response = w::modal(ctx, egui::Id::unique("my-accounts")).show(ctx, |ui| {
        ui.set_width(width);
        if let Some(message) = pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.add(egui::Label::new(w::text_medium(message, 15.0, t.text)).wrap());
            });
        } else {
            let viewport = (avail.y - 74.0).clamp(112.0, 548.0);
            let columns_h = (viewport - 103.0).clamp(340.0, 445.0);
            egui::ScrollArea::new([width < 560.0, true])
                .id_salt("account-dialog-content")
                .min_scrolled_height(viewport)
                .max_height(viewport)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_width(560.0);
                    content(ui, columns_h);
                });
        }
    });
    response.should_close()
}

pub(crate) fn dialog(app: &mut SteamApp, ctx: &egui::Context) {
    if !app.accounts.open {
        return;
    }
    let t = app.prefs.theme.clone();
    let pending = app.accounts.pending.map(|_| {
        if has_downloads(&app.state) {
            t!("Pausing downloads and saving the queue…")
        } else {
            t!("Switching accounts…")
        }
    });
    let close = accounts_modal(ctx, pending, &t, |ui, h| picker(app, ui, &t, true, h));
    if close && app.accounts.pending.is_none() {
        app.accounts.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_dialog_recovers_after_spinner_and_resize_at_high_dpi() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx);
        let theme = Theme::default();
        let show = |pixels: [f32; 2], scale: f32, pending: bool| {
            let size = vec2(pixels[0], pixels[1]) / scale;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut viewport = Rect::NOTHING;
            let mut last_row = Rect::NOTHING;
            for _ in 0..4 {
                let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let _ = ctx.run_ui(input, |_| {
                    accounts_modal(&ctx, pending.then_some("Switching accounts…"), &theme, |ui, h| {
                        viewport = ui.clip_rect().intersect(screen);
                        ui.allocate_space(vec2(300.0, 44.0));
                        let (body, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
                        last_row = Rect::from_min_size(body.min + vec2(0.0, 44.0 + 6.0 * 56.0), vec2(220.0, 52.0));
                        ui.allocate_space(vec2(300.0, 28.0));
                    });
                });
            }
            if !pending {
                println!("Dialog {pixels:?} @ {scale}x: clip {viewport:?}, last row {last_row:?}");
                assert!(viewport.height() >= (size.y - 74.0).min(545.0) - 1.0, "{viewport:?}");
                if size.y >= 620.0 {
                    assert!(viewport.contains_rect(last_row), "row 7 clipped: {last_row:?} in {viewport:?}");
                }
            }
        };
        show([2169.0, 1351.0], 1.5, false);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            show([2169.0, 1351.0], scale, true);
            show([2169.0, 1351.0], scale, false);
            show([800.0, 500.0], scale, false);
            show([2169.0, 1351.0], scale, false);
        }
    }

    fn local(id: u64, time: u64) -> LocalAccount {
        LocalAccount {
            steam_id: id,
            account_name: format!("private-{id}"),
            persona_name: "Same".into(),
            last_login: Some(time),
            most_recent: false,
        }
    }
    fn saved(id: u64) -> SavedAccount {
        SavedAccount {
            steam_id: id,
            account_name: "other-login".into(),
            persona_name: String::new(),
            avatar_hash: None,
            refresh_token: String::new(),
            guard_data: None,
        }
    }
    #[test]
    fn same_nickname_is_not_the_same_account() {
        let mut choices = Choices::default();
        choices.aliases.insert(2, "Home".to_owned());
        let local = [local(1, 30), local(2, 10), local(1, 15), local(3, 60)];
        let rows = profiles(&[saved(2), saved(9)], &local, 0, &choices);
        assert_eq!(rows.iter().map(|p| p.id).collect::<Vec<_>>(), [2, 9, 3, 1]);
        assert_eq!(rows[0].display(&choices), "Home");
        assert_eq!(rows[1].display(&choices), t!("Steam profile"));
        assert!(!rows[2].remembered && !rows[3].remembered);
        choices.pinned.insert(1);
        let rows = profiles(&[saved(2)], &local, 3, &choices);
        assert_eq!(rows.iter().map(|p| p.id).collect::<Vec<_>>(), [3, 1, 2]);
        assert!(rows[0].active);
    }
    #[test]
    fn game_and_file_operations_still_prevent_switch() {
        let mut s = client::State::default();
        assert_eq!(block_reason(&s), None);
        s.playing = Some(22);
        assert!(block_reason(&s).is_some());
        s.playing = None;
        s.cloud_syncing.insert(22);
        assert!(block_reason(&s).is_some());
        s.cloud_syncing.clear();
        s.launching = Some(22);
        assert!(block_reason(&s).is_some());
        s.launching = None;
        s.downloads.insert(
            22,
            model::DownloadStatus {
                phase: model::DownloadPhase::Verifying,
                ..Default::default()
            },
        );
        assert!(block_reason(&s).is_some());
        assert!(!has_downloads(&s));
    }

    #[test]
    fn switching_accounts_does_not_require_manual_pause() {
        use model::DownloadPhase::*;
        let mut s = client::State::default();
        assert!(!has_downloads(&s));
        s.download_queue.push(42);
        assert!(has_downloads(&s));
        assert_eq!(block_reason(&s), None);
        s.download_queue.clear();
        for phase in [
            Queued,
            Preparing,
            Checking,
            Downloading,
            Finishing,
            Done,
            Failed,
        ] {
            for paused in [false, true] {
                s.downloads.insert(
                    22,
                    model::DownloadStatus {
                        app_id: 22,
                        phase,
                        paused,
                        ..Default::default()
                    },
                );
                assert_eq!(block_reason(&s), None);
                assert_eq!(has_downloads(&s), !matches!(phase, Done | Failed));
            }
        }
    }
}
