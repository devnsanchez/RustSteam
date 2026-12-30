//! Downloads: update queue, recently updated games, and download settings.
//! Keep the active profile's transfers separate from local manifest updates.

use egui::{Align, Layout, Rect, Sense, Ui, vec2};
use extensions::{Ctx, Extension, Manifest, PageSpec};
use i18n::t;
use model::{InstallState, art};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use ui::{Theme, icons, widgets as w};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    pub region: String,
    pub limit_bandwidth: bool,
    /// KB/s
    pub limit_kbps: u32,
    pub while_playing: bool,
    pub schedule: bool,
    pub schedule_from: u8,
    pub schedule_to: u8,
    pub show_bits: bool,
    /// Parallel chunk downloads.
    pub connections: u32,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            region: "auto".into(),
            limit_bandwidth: false,
            limit_kbps: 10_000,
            while_playing: false,
            schedule: false,
            schedule_from: 1,
            schedule_to: 7,
            show_bits: false,
            connections: 16,
        }
    }
}

pub struct Downloads {
    flags: super::settings::SharedFlags,
    /// Regions measured from this PC, fastest first.
    regions: Option<Vec<model::DownloadRegion>>,
    probing: bool,
    region_sent: bool,
    settings: DownloadSettings,
    /// Last limits sent to the engine.
    sent: Option<(u64, u32)>,
    pause: GamePause,
    /// Network and disk speed (bytes/s), one sample a second, for the graph.
    history: std::collections::VecDeque<(u64, u64)>,
    last_sample: Option<std::time::Instant>,
    /// Queued game being dragged to a new place.
    dragging: Option<model::AppId>,
    /// Order just sent to the engine, shown until the engine reports it.
    pending_order: Option<Vec<model::AppId>>,
}

/// One game stopping must not release another game's pause. The client also
/// emits LoggedIn after a reconnect, without having changed the active account.
#[derive(Default)]
struct GamePause {
    owner: Option<model::SteamId>,
    games: HashSet<model::AppId>,
    /// False until the engine confirms a pause. A later manual resume from
    /// any view revokes our ownership, even if the user then pauses again.
    transfers: HashMap<model::AppId, bool>,
    /// Once the user resumes an existing transfer, later progress reports
    /// and other games must not trigger another pause in this play session.
    considered: HashSet<model::AppId>,
}

impl GamePause {
    fn update(&mut self, event: &client::Event, ctx: &mut Ctx, while_playing: bool) {
        use client::{Command, Event};
        match event {
            Event::LoggedOut { .. } => *self = Self::default(),
            Event::LoggedIn { steam_id, .. } => {
                if self.owner != Some(*steam_id) {
                    *self = Self { owner: Some(*steam_id), ..Default::default() };
                } else if ctx.state.link == client::Link::Online && self.games.is_empty() {
                    // Reconcile requests whose acknowledgement was lost.
                    // The worker clears only pauses it owns (paused_by_game).
                    for (app_id, _) in self.transfers.drain() {
                        ctx.send(Command::GameDownloadPause { steam_id: *steam_id, app_id, pause: false });
                    }
                } else if ctx.state.link == client::Link::Online && !while_playing {
                    // The worker can reject a queued pause if the connection
                    // drops first. Retry once per reconnect, never on every
                    // progress tick. A manual resume removes the entry.
                    for (&app_id, &confirmed) in &self.transfers {
                        if !confirmed {
                            ctx.send(Command::GameDownloadPause { steam_id: *steam_id, app_id, pause: true });
                        }
                    }
                }
                self.resume_if_ready(ctx);
            }
            Event::GameStarted { app_id } => {
                let Some(steam_id) = self.owner else { return };
                if steam_id != ctx.state.steam_id || !self.games.insert(*app_id) || while_playing {
                    return;
                }
                let mut paused = false;
                for (&id, d) in &ctx.state.downloads {
                    if ctx.state.link == client::Link::Online && self.first_active(d) {
                        self.transfers.insert(id, false);
                        ctx.send(Command::GameDownloadPause { steam_id, app_id: id, pause: true });
                        paused = true;
                    }
                }
                if paused {
                    ctx.toast(t!("Downloads paused while you play"));
                }
            }
            Event::GameStopped { app_id } if self.games.remove(app_id) => {
                if self.games.is_empty() { self.considered.clear(); }
                self.resume_if_ready(ctx);
            }
            Event::Download(d) => {
                if let Some(confirmed) = self.transfers.get_mut(&d.app_id) {
                    // While disconnected the engine suspends the transfer on
                    // its own. This is not confirmation of our pause.
                    if ctx.state.link != client::Link::Online { return; }
                    if d.paused {
                        *confirmed = true;
                        self.resume_if_ready(ctx);
                    } else if *confirmed {
                        self.transfers.remove(&d.app_id);
                    }
                } else if !while_playing && !self.games.is_empty()
                    && self.owner == Some(ctx.state.steam_id) && ctx.state.link == client::Link::Online
                    && self.first_active(d) {
                    self.transfers.insert(d.app_id, false);
                    ctx.send(Command::GameDownloadPause { steam_id: ctx.state.steam_id, app_id: d.app_id, pause: true });
                    ctx.toast(t!("Downloads paused while you play"));
                }
            }
            Event::DownloadFinished { app_id, .. } => {
                self.transfers.remove(app_id);
                self.considered.remove(app_id);
            }
            _ => {}
        }
    }

    fn first_active(&mut self, d: &model::DownloadStatus) -> bool {
        matches!(d.phase, model::DownloadPhase::Downloading | model::DownloadPhase::Checking)
            && self.considered.insert(d.app_id) && !d.paused && !self.transfers.contains_key(&d.app_id)
    }

    fn resume_if_ready(&mut self, ctx: &Ctx) {
        let Some(steam_id) = self.owner else { return };
        if self.games.is_empty() && ctx.state.link == client::Link::Online && ctx.state.steam_id == steam_id {
            // A game can close before the engine reports a pause. Keep that
            // request pending until a progress event, cancellation or logout.
            self.transfers.retain(|&app_id, confirmed| {
                if !*confirmed { return true; }
                ctx.send(client::Command::GameDownloadPause { steam_id, app_id, pause: false });
                false
            });
        }
    }
}

/// Keep borrowed manifests throughout. No second account scan, cloned paths
/// or nested searches through every update for every installed game.
fn pending_updates<'a>(ctx: &mut Ctx<'a>) -> Vec<&'a model::InstalledGame> {
    let queued: HashSet<_> = ctx.state.download_queue.iter().copied().collect();
    let mut games: Vec<_> = ctx.local.games.iter().filter(|g| {
        super::library::in_account_library(ctx, g.app_id)
            && !queued.contains(&g.app_id)
            && ctx.state.downloads.get(&g.app_id).is_none_or(|d| {
                matches!(d.phase, model::DownloadPhase::Done | model::DownloadPhase::Failed)
            })
    }).collect();
    let flagged = |g: &&model::InstalledGame| matches!(g.state, InstallState::UpdateRequired | InstallState::Downloading);
    if ctx.with_ext::<super::library::Library, _>("library", |library, cx| {
        games.retain(|g| flagged(g) || library.needs_update(cx, g));
    }).is_none() {
        games.retain(flagged);
    }
    games.sort_by(|a, b| model::cmp_ignore_case(&a.name, &b.name));
    games
}

// Copy only when a button actually moves an item. Drawing a row never needs
// its own copy of the queue.
fn reordered(queue: &[model::AppId], from: usize, to: usize) -> Vec<model::AppId> {
    let mut order = queue.to_vec();
    if from < to {
        order[from..=to].rotate_left(1);
    } else {
        order[to..=from].rotate_right(1);
    }
    order
}

/// Seconds of speed history the graph shows.
const HISTORY: usize = 120;

fn remaining_minutes(d: &model::DownloadStatus) -> Option<u64> {
    let remaining = d.download_total.saturating_sub(d.downloaded);
    (remaining > 0 && d.speed > 0).then(|| remaining.div_ceil(d.speed).div_ceil(60))
}

/// A float rounds a nearly finished large download up to 100%. Keep the
/// percentage exact, and distinguish an unknown size from an empty transfer.
fn transfer_percent(done: u64, total: u64) -> Option<u8> {
    (total != 0).then(|| (u128::from(done.min(total)) * 100 / u128::from(total)) as u8)
}

/// Reuse the shared edge of neighboring samples. A single mesh avoids seams
/// and replaces up to 119 separately allocated, anti-aliased polygons.
fn graph_fill(line: &[egui::Pos2], bottom: f32, color: egui::Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices(line.len() * 2);
    mesh.reserve_triangles(line.len().saturating_sub(1) * 2);
    for (i, &point) in line.iter().enumerate() {
        mesh.colored_vertex(point, color);
        mesh.colored_vertex(egui::pos2(point.x, bottom), color);
        if i > 0 {
            let j = (i * 2) as u32;
            mesh.add_triangle(j - 2, j, j - 1);
            mesh.add_triangle(j - 1, j, j + 1);
        }
    }
    mesh
}

/// Downloads that are still running (not finished or failed).
fn running(state: &client::State) -> impl Iterator<Item = &model::DownloadStatus> {
    state.downloads.values().filter(|d| !matches!(d.phase, model::DownloadPhase::Done | model::DownloadPhase::Failed))
}

/// Keep the action on the same game across progress updates and row reordering.
/// A separate file verification has its own cancellation command and no pause.
fn transfer_button(ui: &mut Ui, t: &Theme, d: &model::DownloadStatus, compact: bool) -> Option<(egui::Response, client::Command)> {
    if d.verifying() || d.phase == model::DownloadPhase::Finishing {
        return None;
    }
    let app_id = d.app_id;
    let (icon, label, cmd) = if d.paused {
        (icons::PLAY, t!("Resume"), client::Command::ResumeDownload { app_id })
    } else {
        ("\u{E39E}", t!("Pause"), client::Command::PauseDownload { app_id })
    };
    let response = ui.push_id(("download-toggle", app_id, d.paused), |ui| {
        if compact {
            w::icon_button(ui, t, icon, label, false, 0)
        } else {
            let kind = if d.paused { w::Kind::Primary } else { w::Kind::Secondary };
            w::button(ui, t, Some(icon), label, kind, w::Size::Md)
        }
    }).inner;
    Some((response, cmd))
}

impl Downloads {
    pub fn new(flags: super::settings::SharedFlags) -> Self {
        Self { flags, regions: None, probing: false, region_sent: false, settings: Default::default(), sent: None, pause: Default::default(), history: Default::default(), last_sample: None, dragging: None, pending_order: None }
    }

    /// Record the current speeds once a second while anything runs; the
    /// graph starts over when downloads stop.
    fn sample(&mut self, ctx: &Ctx) {
        let mut any = false;
        let (mut net, mut disk) = (0u64, 0u64);
        for d in running(ctx.state).filter(|d| !d.paused) {
            any = true;
            net += d.speed;
            disk += d.disk_speed;
        }
        if !any && running(ctx.state).next().is_none() {
            self.history.clear();
            self.last_sample = None;
            return;
        }
        let now = std::time::Instant::now();
        if self.last_sample.is_some_and(|t| now.duration_since(t).as_secs_f32() < 1.0) {
            return;
        }
        self.last_sample = Some(now);
        self.history.push_back((net, disk));
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }
}

impl Extension for Downloads {
    fn manifest(&self) -> Manifest {
        Manifest { id: "downloads", name: "Downloads", author: "RustSteam", description: "Download queue and settings", core: true, ..Manifest::DEFAULT }
    }

    fn pages(&self) -> Vec<PageSpec> {
        vec![PageSpec::new("downloads", "Downloads", icons::DOWNLOAD).hidden().order(900)]
    }

    fn on_event(&mut self, event: &client::Event, ctx: &mut Ctx) {
        self.pause.update(event, ctx, self.settings.while_playing);
        match event {
            client::Event::LoggedIn { .. } | client::Event::LoggedOut { .. } => {
                self.dragging = None;
                self.pending_order = None;
                self.history.clear();
                self.last_sample = None;
                self.sent = None;
                self.region_sent = false;
                if matches!(event, client::Event::LoggedOut { .. }) {
                    return;
                }
            }
            client::Event::Regions(list) => {
                self.regions = Some(list.clone());
                self.probing = false;
            }
            client::Event::Download(_) => self.sample(ctx),
            _ => {}
        }
        self.sync_limits(ctx);
    }

    fn page(&mut self, _page: &str, ui: &mut Ui, ctx: &mut Ctx) {
        let t = ctx.theme.clone();
        self.sync_limits(ctx);
        self.sample(ctx);
        if running(ctx.state).next().is_some() {
            // Keep the speed and graph moving while the page is open.
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(26.0);
            w::centered(ui, 1100.0, 32.0, |ui| {
                // Use the active session only. A switched-out profile keeps its own queue.
                let persona = ctx.state.persona_name.trim();
                let account = (t.suite_style() && !persona.is_empty())
                    .then(|| format!("{} · {persona}", t!("Account")));
                w::page_title(ui, &t, t!("Downloads"), account.as_deref());
                self.speed_card(ui, &t, ctx);
                ui.add_space(20.0);
                self.active(ui, &t, ctx);

                let queue = pending_updates(ctx);
                w::section(ui, &t, &t!("Up next ({n})", n = queue.len()), None);
                if ctx.state.apps.is_none() {
                    w::loading(ui, &t, t!("Loading your library…"));
                } else if queue.is_empty() {
                    w::card(&t).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(w::text(icons::CHECK, 22.0, t.play));
                            ui.vertical(|ui| {
                                ui.label(w::text_semibold(t!("Everything is up to date"), 15.0, t.text));
                                ui.label(w::text(t!("Updates show up here when a game needs one."), 13.0, t.text_dim));
                            });
                        });
                    });
                }
                if queue.len() > 1 {
                    if w::button(ui, &t, Some(icons::DOWNLOAD), t!("Download all"), w::Kind::Primary, w::Size::Sm).clicked() {
                        for g in &queue {
                            ctx.request(&format!("update:{}", g.app_id));
                        }
                    }
                    ui.add_space(8.0);
                }
                for g in &queue {
                    // This is the manifest flag, not a transfer RustSteam can pause.
                    let status = if g.state == InstallState::Downloading { format!("Steam · {}", t!("Downloading")) } else { t!("Update required").to_string() };
                    ui.push_id(("update", g.app_id), |ui| {
                        row(ui, &t, ctx, g.app_id, &g.name, &status, &ui::bytes(g.size_on_disk), true);
                    });
                }
                ui.add_space(20.0);

                let mut recent: Vec<_> = ctx.local.games.iter().filter(|g| g.last_updated.is_some()).collect();
                recent.sort_by_key(|g| std::cmp::Reverse(g.last_updated));
                w::section(ui, &t, &format!("{} · {}", t!("Recently updated"), t!("This PC")), None);
                if recent.is_empty() {
                    ui.label(w::text(t!("No games installed on this PC yet."), 13.5, t.text_faint));
                }
                for g in recent.iter().take(12) {
                    let when = g.last_updated.map(ui::ago).unwrap_or_default();
                    let mut detail = t!("Updated {when}", when = when);
                    if let Some(b) = g.last_update_bytes {
                        detail = format!("{detail}  ·  {}", t!("{size} downloaded", size = ui::bytes(b)));
                    }
                    ui.push_id(("recent", g.app_id), |ui| {
                        row(ui, &t, ctx, g.app_id, &g.name, &detail, &t!("{size} on disk", size = ui::bytes(g.size_on_disk)), false);
                    });
                }
                ui.add_space(40.0);
            });
        });
    }

    fn settings(&mut self, ui: &mut Ui, ctx: &mut Ctx) -> bool {
        let t = ctx.theme.clone();
        self.sync_limits(ctx);
        self.settings_card(ui, &t, ctx);
        true
    }

    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn save(&self) -> Option<String> {
        serde_json::to_string(&self.settings).ok()
    }

    fn load(&mut self, data: &str) {
        self.settings = serde_json::from_str(data).unwrap_or_default();
    }
}

impl Downloads {
    /// The settings, for Big Picture's settings page.
    pub(crate) fn tv_settings(&self) -> DownloadSettings {
        self.settings.clone()
    }

    /// Apply settings changed in Big Picture, like this page would.
    pub(crate) fn tv_apply(&mut self, ctx: &Ctx, s: DownloadSettings) {
        let moved = s.region != self.settings.region;
        self.settings = s;
        self.sync_limits(ctx);
        if moved {
            ctx.send(region_command(&self.settings.region));
        }
    }

    /// Format a transfer speed using the user's bytes/bits preference.
    pub(crate) fn tv_rate(&self, bytes_per_sec: u64) -> String {
        self.rate(bytes_per_sec)
    }

    /// The regions to pick from, fastest first: (id, name). Measures them
    /// the first time.
    pub(crate) fn tv_regions(&mut self, ctx: &Ctx) -> Vec<(String, String)> {
        if self.regions.is_none() && !self.probing {
            self.probing = true;
            ctx.send(client::Command::ProbeRegions);
        }
        self.regions.iter().flatten().map(|r| (if r.cell_id == 0 { format!("host:{}", r.host) } else { r.cell_id.to_string() }, r.name.clone())).collect()
    }

    fn sync_limits(&mut self, ctx: &Ctx) {
        if !self.region_sent && ctx.state.steam_id != 0 {
            self.region_sent = true;
            ctx.send(region_command(&self.settings.region));
        }
        let want = (if self.settings.limit_bandwidth { self.settings.limit_kbps as u64 } else { 0 }, self.settings.connections);
        if self.sent != Some(want) {
            ctx.send(client::Command::DownloadLimits { limit_kbps: want.0, concurrency: want.1 });
            self.sent = Some(want);
        }
    }

    fn rate(&self, bytes_per_sec: u64) -> String {
        if self.settings.show_bits {
            format!("{:.1} Mbps", bytes_per_sec as f64 * 8.0 / 1_000_000.0)
        } else {
            format!("{}/s", ui::bytes(bytes_per_sec))
        }
    }

    /// The running download, the queue, and what finished this session.
    fn active(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx) {
        let mut running: Vec<_> = running(ctx.state).collect();
        running.sort_by_key(|d| d.app_id);
        if !running.is_empty() || !ctx.state.download_queue.is_empty() {
            w::section(ui, t, t!("Downloading"), None);
        }
        for &d in &running {
            let name = ctx.state.app_name(d.app_id).unwrap_or_default().to_string();
            w::card(t).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // Reserve the controls before laying out text. A long title,
                    // status or speed line must never push Pause off the card.
                    let compact = ui.available_width() < 710.0;
                    if ui.available_width() >= 445.0 {
                        let art_w = if compact { 118.0 } else { 184.0 };
                        let (r, _) = ui.allocate_exact_size(vec2(art_w, art_w * 86.0 / 184.0), Sense::hover());
                        w::image_or_skeleton(ui, t, r, &art::header(d.app_id), t.corner_small());
                    }
                    let width = (ui.available_width() - if compact { 90.0 } else { 192.0 }).max(60.0);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.add(egui::Label::new(w::text_bold(&name, 17.0, t.text)).truncate()).on_hover_text(&name);
                        // Downloading / Writing to disk / Checking existing files…
                        // Like Steam: an update shows only its own size (0 / 6 GB),
                        // a verification how much of the game it has checked.
                        let (done, total) = d.shown();
                        let percent = transfer_percent(done, total);
                        let activity = i18n::tr_dyn(d.activity());
                        let status = match percent {
                            Some(value) => format!("{activity}   ·   {value} %"),
                            None => activity,
                        };
                        ui.add(egui::Label::new(w::text_semibold(status, 13.5, if d.paused { t.away } else { t.accent })).wrap());
                        if percent.is_some() {
                            w::progress(ui, t, d.fraction(), width);
                            let mut volume = format!("{} / {}", ui::bytes(done), ui::bytes(total));
                            if !d.paused && d.phase == model::DownloadPhase::Downloading
                                && let Some(minutes) = remaining_minutes(d) {
                                volume.push_str("   ·   ");
                                volume.push_str(&t!("{time} left", time = ui::playtime(minutes)));
                            }
                            ui.add(egui::Label::new(w::text(volume, 12.5, t.text_dim)).wrap());
                        } else if d.paused {
                            ui.add(egui::Label::new(w::text(t!("Files on disk will be checked when you resume."), 12.5, t.text_dim)).wrap());
                        }
                        if !d.paused && !d.verifying() && (d.speed != 0 || d.disk_speed != 0) {
                            let rates = format!(
                                "{}   ·   {}",
                                t!("network {rate}", rate = self.rate(d.speed)),
                                t!("disk {rate}", rate = format!("{}/s", ui::bytes(d.disk_speed)))
                            );
                            ui.add(egui::Label::new(w::text(rates, 12.5, t.text_dim)).wrap());
                        }
                        // The network total covers only the remaining compressed
                        // data. Files and valid partial chunks count on disk.
                        if !d.verifying() && d.download_total > 0 && d.disk_done > 0 && d.disk_total > 0 {
                            let size = format!("{} / {}", ui::bytes(d.disk_done.min(d.disk_total)), ui::bytes(d.disk_total));
                            let disk = t!("{size} on disk, including reused data", size = size);
                            ui.add(egui::Label::new(w::text(disk, 12.5, t.text_dim)).wrap());
                        }
                        notes(ui, t, d);
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::icon_button(ui, t, ui::icons::X, t!("Cancel"), false, 0).clicked() {
                            ctx.send(if d.verifying() { client::Command::CancelVerify { app_id: d.app_id } } else { client::Command::CancelDownload { app_id: d.app_id } });
                        }
                        if let Some((response, command)) = transfer_button(ui, t, d, compact)
                            && response.clicked()
                        {
                            // A manual choice overrides the pause while playing.
                            self.pause.transfers.remove(&d.app_id);
                            ctx.send(command);
                        }
                    });
                });
            });
            ui.add_space(8.0);
        }
        self.queued(ui, t, ctx, &running);
        let mut finished = ctx.state.downloads.values().filter(|d| matches!(d.phase, model::DownloadPhase::Done | model::DownloadPhase::Failed)).peekable();
        if finished.peek().is_some() {
            ui.add_space(12.0);
            w::section(ui, t, t!("Finished this session"), None);
            for d in finished {
                let name = ctx.state.app_name(d.app_id).unwrap_or_default().to_string();
                ui.horizontal(|ui| {
                    let (icon, color) = if d.error.is_some() { (ui::icons::WARNING, t.danger) } else { (ui::icons::CHECK, t.play) };
                    ui.label(w::text(icon, 16.0, color));
                    ui.label(w::text_medium(name, 14.0, t.text));
                    if let Some(e) = &d.error {
                        ui.label(w::text(i18n::tr_dyn(e), 12.5, t.danger));
                    } else {
                        // What came over the network (an update's own size).
                        let size = if d.download_total > 0 { d.download_total } else { d.disk_total };
                        ui.label(w::text(ui::bytes(size), 12.5, t.text_faint));
                    }
                });
                notes(ui, t, d);
            }
        }
        ui.add_space(20.0);
    }

    /// Queued games, in download order; the one downloading is never listed
    /// twice. Drag a row by its handle, or use the arrows, to reorder.
    fn queued(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, running: &[&model::DownloadStatus]) {
        let engine: Vec<model::AppId> = ctx.state.download_queue.iter().copied().filter(|id| !running.iter().any(|d| d.app_id == *id)).collect();
        // Until the engine reports the order we sent, show that one.
        let queue = match &self.pending_order {
            Some(p) if *p == engine => {
                self.pending_order = None;
                engine
            }
            Some(p) if p.len() == engine.len() && p.iter().all(|id| engine.contains(id)) => p.clone(),
            _ => {
                self.pending_order = None;
                engine
            }
        };
        if self.dragging.is_some_and(|d| !queue.contains(&d)) {
            self.dragging = None;
        }
        let n = queue.len();
        let mut rects = Vec::with_capacity(n);
        let mut moved: Option<Vec<model::AppId>> = None;
        for (i, &id) in queue.iter().enumerate() {
            let name = ctx.state.app_name(id).unwrap_or_default().to_string();
            let dragged = self.dragging == Some(id);
            let row = ui.push_id(("queued", id), |ui| ui.horizontal(|ui| {
                let compact = ui.available_width() < 510.0;
                let handle = ui
                    .add(egui::Label::new(w::text(icons::DOTS, 18.0, if dragged { t.accent } else { t.text_faint })).sense(Sense::drag()))
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text(t!("Drag to change the order"));
                if handle.drag_started() {
                    self.dragging = Some(id);
                }
                if !compact {
                    let (r, _) = ui.allocate_exact_size(vec2(92.0, 43.0), Sense::hover());
                    w::image_or_skeleton(ui, t, r, &art::header(id), t.corner_small());
                }
                // Reserve all four actions even when the first row has fewer.
                let control = t.native_metrics.map_or(34.0, |m| m.min_height.max(34.0));
                let title_width = (ui.available_width() - 4.0 * (control + ui.spacing().item_spacing.x)).max(32.0);
                ui.vertical(|ui| {
                    ui.set_width(title_width);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(w::text_semibold(&name, 14.0, t.text)).truncate()).on_hover_text(&name);
                    ui.add(egui::Label::new(w::text(t!("Queued · #{n}", n = i + 1), 12.5, t.text_dim)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if w::icon_button(ui, t, ui::icons::X, t!("Remove from queue"), false, 0).clicked() {
                        ctx.send(client::Command::CancelDownload { app_id: id });
                    }
                    if ui.add_enabled_ui(i + 1 < n, |ui| w::icon_button(ui, t, icons::CARET_DOWN, t!("Move down"), false, 0)).inner.clicked() {
                        moved = Some(reordered(&queue, i, i + 1));
                    }
                    if ui.add_enabled_ui(i > 0, |ui| w::icon_button(ui, t, icons::CARET_UP, t!("Move up"), false, 0)).inner.clicked() {
                        moved = Some(reordered(&queue, i, i - 1));
                    }
                    if i > 1 && w::icon_button(ui, t, icons::LIGHTNING, t!("Download next"), false, 0).clicked() {
                        moved = Some(reordered(&queue, i, 0));
                    }
                });
            }));
            let rect = row.response.rect;
            if dragged {
                ui.painter().rect_filled(rect.expand(3.0), t.corner_small(), t.accent.gamma_multiply(0.12));
            }
            rects.push((id, rect));
            ui.add_space(4.0);
        }
        // Dragging: a line shows where the game will land; letting go moves it.
        if let Some(d) = self.dragging {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let others: Vec<(model::AppId, egui::Rect)> = rects.iter().copied().filter(|(id, _)| *id != d).collect();
            if let Some(pos) = ui.ctx().pointer_latest_pos() {
                let at = others.iter().filter(|(_, r)| r.center().y < pos.y).count();
                if let (Some(first), Some(last)) = (rects.first(), rects.last()) {
                    let y = match others.get(at) {
                        Some((_, r)) => r.top() - 2.0,
                        None => others.last().map(|(_, r)| r.bottom() + 2.0).unwrap_or(last.1.bottom()),
                    };
                    ui.painter().hline(first.1.left()..=first.1.right(), y, egui::Stroke::new(2.0, t.accent));
                }
                if ui.input(|i| i.pointer.any_released()) {
                    let mut order: Vec<model::AppId> = others.iter().map(|(id, _)| *id).collect();
                    order.insert(at.min(order.len()), d);
                    if order != queue {
                        moved = Some(order);
                    }
                    self.dragging = None;
                }
            }
            if !ui.input(|i| i.pointer.any_down()) {
                self.dragging = None;
            }
        }
        if let Some(order) = moved {
            ctx.send(client::Command::ReorderDownloads(order.clone()));
            self.pending_order = Some(order);
        }
    }

    fn speed_card(&self, ui: &mut Ui, t: &Theme, ctx: &Ctx) {
        let total: u64 = ctx.local.games.iter().map(|g| g.size_on_disk).sum();
        let active: Vec<&model::DownloadStatus> = running(ctx.state).collect();
        let speed: u64 = active.iter().filter(|d| !d.paused).map(|d| d.speed).sum();
        let disk: u64 = active.iter().filter(|d| !d.paused).map(|d| d.disk_speed).sum();
        w::card(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let metrics = [
                (t!("Current speed"), self.rate(speed), t.accent),
                (t!("Disk"), format!("{}/s", ui::bytes(disk)), t.text_dim),
                (t!("Installed"), t!("{n} games · {size}", n = ctx.local.games.len(), size = ui::bytes(total)), t.text),
                (t!("Libraries"), ctx.local.libraries.len().to_string(), t.text),
            ];
            let count = if ui.available_width() >= 760.0 { 4 } else { 2 };
            for row in metrics.chunks(count) {
                ui.columns(count, |columns| {
                    for (column, (label, value, color)) in columns.iter_mut().zip(row) {
                        column.spacing_mut().item_spacing.y = 3.0;
                        column.label(w::text_medium(*label, 12.5, t.text_dim));
                        column.add(egui::Label::new(w::text_semibold(value, 16.0, *color)).wrap());
                    }
                });
            }
            ui.add_space(8.0);
            // Network speed over the last two minutes (disk speed as a fainter line).
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0), Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, t.corner_small(), t.raised);
            for i in 1..4 {
                let y = rect.top() + rect.height() * i as f32 / 4.0;
                p.hline(rect.x_range(), y, egui::Stroke::new(1.0, t.border));
            }
            let message = if active.is_empty() {
                Some(t!("No active downloads").to_string())
            } else if active.iter().all(|d| d.paused) {
                Some(t!("Paused").to_string())
            } else {
                None
            };
            if self.history.len() >= 2 && message.is_none() {
                let peak = self.history.iter().map(|(n, d)| (*n).max(*d)).max().unwrap_or(0).max(1_000_000) as f32;
                let inner = rect.shrink2(vec2(0.0, 6.0));
                let x_of = |i: usize| rect.right() - (self.history.len() - 1 - i) as f32 * rect.width() / (HISTORY - 1) as f32;
                let y_of = |v: u64| inner.bottom() - inner.height() * (v as f32 / peak);
                let line = |pick: fn(&(u64, u64)) -> u64| -> Vec<egui::Pos2> {
                    self.history.iter().enumerate().map(|(i, s)| egui::pos2(x_of(i), y_of(pick(s)))).collect()
                };
                let net = line(|s| s.0);
                p.add(graph_fill(&net, rect.bottom(), t.accent.gamma_multiply(0.18)));
                p.add(egui::Shape::line(line(|s| s.1), egui::Stroke::new(1.5, t.text_dim)));
                p.add(egui::Shape::line(net, egui::Stroke::new(2.0, t.accent)));
            } else {
                // Checking files (no transfer yet) shows what it is doing.
                let text = message.unwrap_or_else(|| active.first().map(|d| i18n::tr_dyn(d.activity()).to_string()).unwrap_or_default());
                p.text(rect.center(), egui::Align2::CENTER_CENTER, text, w::font(12.5), t.text_faint);
            }
        });
    }

    /// Settings → Downloads (below the automatic updates switch there).
    fn settings_card(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        if self.regions.is_none() && !self.probing {
            self.probing = true;
            ctx.send(client::Command::ProbeRegions);
        }
        ui.add_space(10.0);
        self.region_card(ui, t, ctx);
        ui.add_space(10.0);
        let s = &mut self.settings;
        w::card(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("dl-settings").num_columns(2).spacing(vec2(32.0, 14.0)).show(ui, |ui| {

                ui.label(w::text_medium(t!("Limit bandwidth"), 14.0, t.text));
                ui.horizontal(|ui| {
                    ui.add(super::settings::toggle(&mut s.limit_bandwidth));
                    ui.add_enabled(s.limit_bandwidth, egui::Slider::new(&mut s.limit_kbps, 256..=100_000).logarithmic(true).suffix(" KB/s"));
                });
                ui.end_row();

                ui.label(w::text_medium(t!("Allow downloads while playing"), 14.0, t.text));
                ui.add(super::settings::toggle(&mut s.while_playing));
                ui.end_row();

                ui.label(w::text_medium(t!("Only auto-update games between"), 14.0, t.text));
                ui.horizontal(|ui| {
                    ui.add(super::settings::toggle(&mut s.schedule));
                    ui.add_enabled_ui(s.schedule, |ui| {
                        ui.add(egui::DragValue::new(&mut s.schedule_from).range(0..=23).suffix(":00"));
                        ui.label("—");
                        ui.add(egui::DragValue::new(&mut s.schedule_to).range(0..=23).suffix(":00"));
                    });
                });
                ui.end_row();

                ui.label(w::text_medium(t!("Show speeds in bits per second"), 14.0, t.text));
                ui.add(super::settings::toggle(&mut s.show_bits));
                ui.end_row();

                ui.label(w::text_medium(t!("Parallel connections"), 14.0, t.text));
                ui.add(egui::Slider::new(&mut s.connections, 4..=48));
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.label(w::text(t!("RustSteam measures Steam's content servers and uses the fastest one, reuses unchanged parts of games when updating, and checks every piece as it arrives."), 12.5, t.text_faint));
        });
    }
}

impl Downloads {
    /// Every download region, measured from this PC, fastest first.
    fn region_card(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        w::card(t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(w::text_semibold(t!("Download region"), 14.5, t.text));
                    ui.label(w::text(t!("Measured from this PC: each region downloads a piece of a real game, fastest first."), 12.5, t.text_dim));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(!self.probing, |ui| {
                        if w::button(ui, t, Some(icons::REFRESH), if self.probing { t!("Measuring…") } else { t!("Measure again") }, w::Kind::Ghost, w::Size::Sm).clicked() {
                            self.probing = true;
                            ctx.send(client::Command::ProbeRegions);
                        }
                    });
                });
            });
            ui.add_space(8.0);
            let mut pick: Option<String> = None;
            let current = self.settings.region.clone();
            let mut option = |ui: &mut Ui, id: String, name: String, ping: Option<u32>, speed: Option<u32>, tier: Option<u8>| {
                let on = current == id;
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                if on || resp.hovered() {
                    ui.painter().rect_filled(r, t.corner_small(), if on { t.accent.gamma_multiply(0.16) } else { t.surface_hover });
                }
                let dot = egui::pos2(r.left() + 14.0, r.center().y);
                ui.painter().circle_stroke(dot, 6.5, egui::Stroke::new(1.5, if on { t.accent } else { t.text_faint }));
                if on {
                    ui.painter().circle_filled(dot, 3.5, t.accent);
                }
                ui.painter().text(egui::pos2(r.left() + 30.0, r.center().y), egui::Align2::LEFT_CENTER, &name, w::font_medium(13.5), t.text);
                if let Some(tier) = tier {
                    let (label, color) = match tier {
                        3 => (t!("Fastest"), t.online),
                        2 => (t!("Fast"), t.online),
                        1 => (t!("Average"), t.away),
                        _ => (t!("Slow"), t.text_faint),
                    };
                    // Speed bars + label, then the measured speed (or ping).
                    let x = r.right() - 200.0;
                    for i in 0..4u8 {
                        let bar = Rect::from_min_size(egui::pos2(x + i as f32 * 6.0, r.center().y + 5.0 - (i as f32 + 1.0) * 3.0), vec2(4.0, (i as f32 + 1.0) * 3.0));
                        ui.painter().rect_filled(bar, 1.0, if i <= tier { color } else { t.raised });
                    }
                    ui.painter().text(egui::pos2(x + 30.0, r.center().y), egui::Align2::LEFT_CENTER, label, w::font(12.5), color);
                }
                let ping_text = match (speed, ping) {
                    (Some(0), _) => t!("didn't download").to_string(),
                    (Some(kb), _) => format!("{:.1} MB/s", kb as f32 / 1024.0),
                    (None, Some(ms)) => format!("{ms} ms"),
                    (None, None) if tier.is_some() => t!("unreachable").to_string(),
                    (None, None) => String::new(),
                };
                ui.painter().text(egui::pos2(r.right() - 12.0, r.center().y), egui::Align2::RIGHT_CENTER, ping_text, w::font(12.5), t.text_dim);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    pick = Some(id);
                }
            };
            option(ui, "auto".into(), t!("Automatic (recommended)").to_string(), None, None, None);
            match &self.regions {
                None => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(t.accent));
                        ui.label(w::text(t!("Measuring every region…"), 12.5, t.text_faint));
                    });
                }
                Some(list) => {
                    // The whole list, fastest first (no tiny scroll box).
                    for r in list {
                        let id = if r.cell_id == 0 { format!("host:{}", r.host) } else { r.cell_id.to_string() };
                        option(ui, id, r.name.clone(), r.ping_ms, r.speed_kbps, Some(r.speed_tier()));
                    }
                }
            }
            if let Some(id) = pick {
                self.settings.region = id;
                ctx.send(region_command(&self.settings.region));
            }
        });
    }
}

/// "auto", a Steam cell id, or "host:<name>" for a partner CDN.
fn region_command(region: &str) -> client::Command {
    match region.strip_prefix("host:") {
        Some(host) => client::Command::DownloadRegion { cell_id: None, host: Some(host.to_string()) },
        None => client::Command::DownloadRegion { cell_id: region.parse().ok(), host: None },
    }
}

fn row(ui: &mut Ui, t: &Theme, ctx: &mut Ctx, app_id: u32, name: &str, status: &str, size: &str, pending: bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), Sense::click());
    // Keep the row and its stable ID, but avoid loading offscreen artwork.
    // Preserve all controls while navigating with the keyboard or a menu.
    if !ui.is_rect_visible(rect) && !resp.context_menu_opened()
        && ui.memory(|m| m.focused().is_none()) && !ui.input(|i| i.key_pressed(egui::Key::Tab))
    {
        ui.add_space(8.0);
        return;
    }
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
    ui.painter().rect_filled(rect, t.corner(), w::mix(t.surface, t.surface_hover, hover));
    // Click opens the game; right-click has Steam's usual actions.
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        ctx.navigate("library", Some(app_id.to_string()));
    }
    resp.context_menu(|ui| {
        ui.set_min_width(220.0);
        let mut go = |ui: &mut Ui, icon: &str, label: &str, arg: String| {
            if ui.button(format!("{icon}   {label}")).clicked() {
                ctx.navigate("library", Some(arg));
                ui.close();
            }
        };
        go(ui, icons::BOOKS, t!("Open game page"), app_id.to_string());
        go(ui, icons::NOTE, t!("See what's new"), format!("news:{app_id}"));
        go(ui, icons::SHIELD, t!("Verify game files"), format!("verify:{app_id}"));
        go(ui, icons::SLIDERS, t!("Properties…"), format!("props:{app_id}"));
        if ui.button(format!("{}   {}", icons::FOLDER, t!("Browse local files"))).clicked() {
            if let Some(g) = ctx.local.games.iter().find(|g| g.app_id == app_id) {
                local::open_folder(&g.install_dir);
            }
            ui.close();
        }
    });
    let mut content = rect.shrink2(vec2(14.0, 0.0));
    if rect.width() >= 540.0 {
        let img = Rect::from_min_size(rect.min + vec2(10.0, 10.0), vec2(116.0, 54.0));
        w::image_or_skeleton(ui, t, img, &art::header(app_id), t.corner_small());
        content.min.x = img.right() + 16.0;
    }
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(content).layout(Layout::right_to_left(Align::Center)));
    let (icon, label, kind) = if pending {
        (icons::DOWNLOAD, t!("Update"), w::Kind::Primary)
    } else {
        (icons::NOTE, t!("What's new"), w::Kind::Ghost)
    };
    let button = if content.width() < 350.0 {
        w::icon_button(&mut c, t, icon, label, false, 0)
    } else {
        w::button(&mut c, t, Some(icon), label, kind, w::Size::Sm)
    };
    if button.clicked() {
        if !pending {
            ctx.navigate("library", Some(format!("news:{app_id}")));
        } else if !ctx.request(&format!("update:{app_id}")) {
            ctx.navigate("library", Some(format!("update:{app_id}")));
        }
    }
    let width = (button.rect.left() - content.left() - 12.0).max(1.0);
    c.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.add(egui::Label::new(w::text_semibold(name, 15.0, t.text)).truncate()).on_hover_text(name);
        let detail = format!("{status}  ·  {size}");
        ui.add(egui::Label::new(w::text(&detail, 12.5, if pending { t.away } else { t.text_dim })).truncate())
            .on_hover_text(detail);
    });
    ui.add_space(8.0);
}

/// Things that didn't stop the download but are worth knowing, like a part
/// of the game the account's license doesn't include (Steam skips those too).
fn notes(ui: &mut Ui, t: &Theme, d: &model::DownloadStatus) {
    if d.notes.is_empty() {
        return;
    }
    let text = if d.notes.len() == 1 {
        t!("1 part of this game was skipped: {why}", why = d.notes[0])
    } else {
        t!("{n} parts of this game were skipped (your license doesn't include them)", n = d.notes.len())
    };
    ui.add(egui::Label::new(w::text(format!("{}  {text}", ui::icons::INFO), 12.0, t.text_faint)).wrap()).on_hover_text(d.notes.join("\n"));
}

#[cfg(test)]
mod download_regressions {
    use super::*;

    #[test]
    fn account_switch_and_game_pauses_respect_manual_controls_and_reconnects() {
        use client::{Command, Event};
        let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let local = local::LocalState::default();
        let theme = Theme::default();
        let mut registry = extensions::Registry::default();
        let mut actions = Vec::new();
        let mut pause = GamePause::default();
        let mut state = client::State::default();
        let mut emit = |event: Event, online| {
            state.apply(&event);
            state.link = if online { client::Link::Online } else { client::Link::Offline };
            let mut ctx = Ctx::new(&state, &local, &theme, 1.0, &client, &mut registry, &mut actions);
            pause.update(&event, &mut ctx, false);
        };
        let login = |steam_id| Event::LoggedIn { steam_id, account: "test".into() };
        let progress = |paused| Event::Download(model::DownloadStatus {
            app_id: 37, phase: model::DownloadPhase::Downloading, paused, ..Default::default()
        });
        let start = |app_id| Event::GameStarted { app_id };
        let stop = |app_id| Event::GameStopped { app_id };
        emit(login(10), true);
        // A transfer can still be preparing when the first game starts.
        emit(Event::Download(model::DownloadStatus {
            app_id: 37, phase: model::DownloadPhase::Preparing, ..Default::default()
        }), true);
        emit(start(90), true);
        assert!(commands.try_recv().is_err());
        emit(progress(false), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(true), true);
        emit(progress(false), true);
        emit(progress(false), true);
        emit(start(91), true);
        emit(stop(90), true);
        emit(stop(91), true);
        assert!(commands.try_recv().is_err(), "manual resume must survive progress and a second game");
        emit(progress(false), true);
        emit(start(1), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(true), true);
        emit(start(2), true);
        emit(stop(11), true);
        emit(login(10), true);
        emit(stop(2), true);
        assert!(commands.try_recv().is_err());
        emit(stop(1), false);
        assert!(commands.try_recv().is_err());
        emit(login(10), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: false })));
        // Manually resume from a different view, then pause again.
        emit(progress(false), true);
        emit(start(3), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(true), true);
        emit(progress(false), true);
        emit(progress(true), true);
        emit(stop(3), true);
        emit(start(4), true);
        emit(stop(4), true);
        assert!(commands.try_recv().is_err());
        // The last game closes before confirmation. Do not release the pause
        // until the worker reports that it is suspended.
        emit(progress(false), true);
        emit(start(5), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(stop(5), true);
        assert!(commands.try_recv().is_err());
        emit(progress(true), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: false })));
        // The game starts just before connectivity is lost. The worker
        // rejects the first command and pauses for network reasons only.
        emit(progress(false), true);
        emit(start(81), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(true), false);
        emit(login(10), false);
        assert!(commands.try_recv().is_err());
        emit(login(10), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(false), true);
        emit(progress(true), true);
        emit(login(10), true);
        assert!(commands.try_recv().is_err());
        emit(stop(81), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: false })));
        // The game can also close while offline. A rejected request must
        // never prevent the next game from pausing the same transfer.
        emit(progress(false), true);
        emit(start(81), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(stop(81), false);
        assert!(commands.try_recv().is_err());
        emit(login(10), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: false })));
        emit(progress(false), true);
        emit(start(82), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
        emit(progress(true), true);
        emit(stop(82), true);
        assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: false })));
        // Discard pending requests on logout or direct account replacement.
        for logout in [false, true] {
            emit(login(10), true);
            emit(progress(false), true);
            emit(start(6), true);
            assert!(matches!(commands.try_recv(), Ok(Command::GameDownloadPause { steam_id: 10, app_id: 37, pause: true })));
            emit(stop(6), true);
            if logout {
                emit(Event::LoggedOut { reason: "test".into() }, false);
            }
            emit(login(if logout { 10 } else { 11 }), true);
            emit(progress(true), true);
            assert!(commands.try_recv().is_err());
        }
    }

    #[test]
    fn account_switch_updates_exclude_other_owners_active_and_queued_games() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let theme = Theme::default();
        let mut local = local::LocalState::default();
        let mut state = client::State::default();
        let mut registry = extensions::Registry::default();
        let mut actions = Vec::new();
        for id in 1..=5 {
            local.games.push(model::InstalledGame {
                app_id: id, name: format!("Game {}", 6-id), install_dir: Default::default(), library: Default::default(),
                size_on_disk: 42, last_updated: None, last_update_bytes: None, last_played: None,
                playtime_minutes: None, state: if id == 4 { InstallState::Downloading } else { InstallState::UpdateRequired },
            });
        }
        state.apps = Some((1..=4).map(|id| (id, model::OwnedApp { app_id: id, ..Default::default() })).collect());
        state.downloads.insert(1, model::DownloadStatus { app_id: 1, phase: model::DownloadPhase::Failed, ..Default::default() });
        state.downloads.insert(2, model::DownloadStatus { app_id: 2, phase: model::DownloadPhase::Checking, paused: true, ..Default::default() });
        state.download_queue = vec![3];
        for enabled in [false, true] {
            if enabled { registry.register(super::super::library::Library::default()); }
            let mut ctx = Ctx::new(&state, &local, &theme, 1.0, &client, &mut registry, &mut actions);
            assert_eq!(pending_updates(&mut ctx).iter().map(|g| g.app_id).collect::<Vec<_>>(), [4, 1]);
        }
    }

    #[test]
    fn transfer_progress_never_rounds_up_the_last_missing_byte() {
        assert_eq!(transfer_percent(0, 0), None);
        assert_eq!(transfer_percent(0, 500), Some(0));
        assert_eq!(transfer_percent(340_000_000, 1 << 30), Some(31));
        assert_eq!(transfer_percent((1 << 30) - 1, 1 << 30), Some(99));
        assert_eq!(transfer_percent(u64::MAX - 1, u64::MAX), Some(99));
        assert_eq!(transfer_percent(u64::MAX, u64::MAX), Some(100));
        assert_eq!(transfer_percent(110, 100), Some(100));
    }

    #[test]
    fn transfer_estimates_round_up_only_for_partial_minutes() {
        let mut d = model::DownloadStatus { download_total: 600, speed: 10, ..Default::default() };
        assert_eq!(remaining_minutes(&d), Some(1));
        d.download_total = 601;
        assert_eq!(remaining_minutes(&d), Some(2));
        d.downloaded = 601;
        assert_eq!(remaining_minutes(&d), None);
        d.downloaded = 0;
        d.speed = 0;
        assert_eq!(remaining_minutes(&d), None);
    }

    #[test]
    fn graph_mesh_keeps_every_sample_and_shares_interior_edges() {
        for n in [2, 20, HISTORY] {
            let points: Vec<_> = (0..n).map(|i| egui::pos2(i as f32, (i % 7) as f32)).collect();
            let mesh = graph_fill(&points, 10.0, egui::Color32::WHITE);
            assert!(mesh.is_valid());
            assert_eq!(mesh.vertices.len(), n * 2);
            assert_eq!(mesh.indices.len(), (n - 1) * 6);
            for (edge, point) in mesh.vertices.chunks_exact(2).zip(points) {
                assert_eq!(edge[0].pos, point);
                assert_eq!(edge[1].pos, egui::pos2(point.x, 10.0));
            }
        }
    }

    #[test]
    fn download_metrics_and_long_queue_titles_fit_narrow_and_wide_panels() {
        let gui = egui::Context::default();
        ui::install_fonts(&gui);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let theme = Theme::default();
        let local = local::LocalState::default();
        let mut registry = extensions::Registry::default();
        let mut actions = Vec::new();
        let mut state = client::State::default();
        state.download_queue = vec![1, 2, 3];
        state.apps = Some(state.download_queue.iter().map(|&id| (id, model::OwnedApp {
            app_id: id, name: "Édition spéciale · International ".repeat(12), ..Default::default()
        })).collect());
        let ctx = Ctx::new(&state, &local, &theme, 1.0, &client, &mut registry, &mut actions);
        let mut downloads = Downloads::new(Default::default());
        for width in [340.0, 509.0, 510.0, 820.0, 1100.0] {
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 720.0));
            let _ = gui.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    downloads.speed_card(ui, &theme, &ctx);
                    downloads.queued(ui, &theme, &ctx, &[]);
                    assert!(ui.min_rect().width() <= width + 1.0, "panel width {width}, used {:?}", ui.min_rect());
                });
            });
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_buttons_move_only_the_selected_game() {
        let queue = [42, 17, 81, 60];
        assert_eq!(reordered(&queue, 1, 2), [42, 81, 17, 60]);
        assert_eq!(reordered(&queue, 1, 0), [17, 42, 81, 60]);
        assert_eq!(reordered(&queue, 3, 0), [60, 42, 17, 81]);
    }

    #[test]
    fn pause_and_resume_clicks_target_the_displayed_download() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx);
        let theme = Theme::default();
        for (compact, width) in [(true, 82.0), (false, 184.0)] {
            let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 86.0));
            for paused in [false, true] {
                let d = model::DownloadStatus { app_id: 42, phase: model::DownloadPhase::Downloading, paused, ..Default::default() };
                let frame = |events| {
                    let mut button = Rect::NOTHING;
                    let mut clicked = None;
                    let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(area), events, ..Default::default() }, |ui| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let cancel = w::icon_button(ui, &theme, icons::X, t!("Cancel"), false, 0);
                                let (response, cmd) = transfer_button(ui, &theme, &d, compact).unwrap();
                                button = response.rect;
                                assert!(area.contains_rect(button) && button.right() <= cancel.rect.left());
                                if response.clicked() {
                                    clicked = Some(cmd);
                                }
                            });
                        });
                    });
                    output.textures_delta.clear();
                    (button, clicked)
                };
                let pos = frame(vec![]).0.center();
                let click = |pressed| frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
                ]).1;
                let _ = click(true);
                assert!(matches!((paused, click(false)),
                    (false, Some(client::Command::PauseDownload { app_id: 42 }))
                    | (true, Some(client::Command::ResumeDownload { app_id: 42 }))
                ));
            }
        }
    }
}
