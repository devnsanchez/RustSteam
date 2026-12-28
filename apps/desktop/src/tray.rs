//! System tray icon. On Windows, right-click opens our own menu window
//! (styled like the app) instead of the plain Windows menu. On Linux the icon
//! is a StatusNotifierItem with the desktop's own menu (tray_linux.rs): a
//! menu window can't be placed at the cursor on Wayland.
//!
//! The menu window is created once and then kept alive hidden, so it opens
//! instantly; it repaints on its own (it doesn't wait for the main window),
//! and it sizes itself to its contents so every item, Exit included, shows
//! at any UI zoom.

use crate::app::SteamApp;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2, ViewportBuilder, ViewportId, pos2, vec2};
use i18n::t;
use model::{Persona, PersonaState};
use std::sync::{Arc, Mutex, mpsc};
#[cfg(windows)]
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use ui::{Theme, icons, widgets as w};

#[derive(Debug, Clone, Copy)]
pub enum TrayCmd {
    Show,
    /// Right-click at this screen position (physical pixels; Windows only).
    #[cfg_attr(not(windows), allow(dead_code))]
    Menu(f64, f64),
    #[cfg(windows)]
    Play { account: model::SteamId, id: model::AppId },
    Page(&'static str),
    Friends,
    Status(PersonaState),
    Exit,
}

pub struct TrayEvent {
    pub command: TrayCmd,
    pub activation_token: Option<String>,
}

impl From<TrayCmd> for TrayEvent {
    fn from(command: TrayCmd) -> Self {
        Self { command, activation_token: None }
    }
}

const MENU_W: f32 = 290.0;
const MENU_ID: &str = "tray-menu";

/// Keep the entire window inside the work area, even on a monitor left of
/// the primary one or with the taskbar docked at the top.
fn menu_rect(anchor: Pos2, work: Rect, height: f32) -> Rect {
    let size = vec2(MENU_W, height).min(work.size());
    let min = (anchor - size).min(work.max - size).max(work.min);
    Rect::from_min_size(min, size)
}

/// Windows tray events use physical desktop coordinates. The taskbar may
/// sit on a different monitor and DPI than RustSteam's main window.
#[cfg(windows)]
fn tray_monitor(cursor: Pos2, zoom: f32) -> Option<(Rect, f32)> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    };
    let point = POINT { x: cursor.x as i32, y: cursor.y as i32 };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut x, mut y) = (0, 0);
    // SAFETY: the handle is borrowed from Windows. The output buffers are
    // initialized, correctly sized and live until the calls return.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0
            || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0 || x == 0 {
            return None;
        }
    }
    let ppp = zoom * x as f32 / 96.0;
    let r = info.rcWork;
    let work = Rect::from_min_max(pos2(r.left as f32, r.top as f32) / ppp, pos2(r.right as f32, r.bottom as f32) / ppp);
    work.is_positive().then_some((work, ppp))
}

/// What the menu shows, copied from the app each frame.
#[derive(Clone, Default)]
struct MenuData {
    signed_in: bool,
    name: String,
    me: Persona,
    online: usize,
    download: Option<String>,
    theme: Theme,
}

#[cfg(windows)]
struct TrayGame {
    id: model::AppId,
    name: String,
    icon: Option<String>,
}

/// Shared between the app and the menu window (which paints on its own).
#[derive(Default)]
struct MenuState {
    open: bool,
    refresh: bool,
    reset_scroll: bool,
    account: model::SteamId,
    avatar: Option<String>,
    #[cfg(windows)]
    recent: Vec<TrayGame>,
    /// Bottom-right corner, at the cursor (logical points).
    anchor: Pos2,
    work_area: Option<Rect>,
    target_ppp: Option<f32>,
    had_focus: bool,
    /// Measured content height.
    height: f32,
    data: MenuData,
}

pub struct Tray {
    #[cfg(windows)]
    icon: Option<(TrayIcon, u128)>,
    #[cfg(target_os = "linux")]
    linux: Option<crate::tray_linux::LinuxTray>,
    #[cfg(target_os = "linux")]
    activator: Option<crate::wayland_activate::Activator>,
    wayland: bool,
    rx: mpsc::Receiver<TrayEvent>,
    tx: Arc<Mutex<mpsc::Sender<TrayEvent>>>,
    menu: Arc<Mutex<MenuState>>,
    /// The menu window exists (created on first use, then kept hidden).
    created: bool,
}

// Windows binds a tray GUID to the executable path. Portable installations
// and concurrent preview windows must not send alerts to each other's icon.
#[cfg(windows)]
fn icon_guid() -> u128 {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"RustSteam/tray/");
    hash.update(std::env::current_exe().unwrap_or_default().as_os_str().as_encoded_bytes());
    if std::env::args().any(|a| a == "--separate") {
        hash.update(std::process::id().to_le_bytes());
    }
    let bytes = hash.finalize();
    u128::from_be_bytes(bytes[..16].try_into().unwrap())
}

/// Keep room for the Windows terminator without splitting a surrogate pair.
#[cfg(windows)]
fn notification_text<const N: usize>(text: &str) -> [u16; N] {
    let mut buffer = [0; N];
    let mut used = 0;
    for ch in text.chars() {
        if used + ch.len_utf16() >= N { break; }
        let ch = if ch == '\0' { ' ' } else { ch };
        used += ch.encode_utf16(&mut buffer[used..]).len();
    }
    buffer
}

impl Tray {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = &cc.egui_ctx;
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        let icon = {
            let guid = icon_guid();
            let icon = TrayIconBuilder::new()
                .with_guid(guid)
                .with_tooltip(i18n::BRAND)
                .with_icon(tray_icon::Icon::from_rgba(ui::brand::icon_rgba(32), 32, 32).expect("valid icon"))
                .build()
                .map_err(|e| tracing::warn!("tray icon unavailable: {e}"))
                .ok();
            let (events_tx, repaint) = (tx.clone(), ctx.clone());
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                let cmd = match e {
                    TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => Some(TrayCmd::Show),
                    TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => Some(TrayCmd::Show),
                    TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Up, position, .. } => Some(TrayCmd::Menu(position.x, position.y)),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    let _ = events_tx.send(cmd.into());
                    repaint.request_repaint_of(ViewportId::ROOT);
                }
            }));
            icon.map(|icon| (icon, guid))
        };
        #[cfg(target_os = "linux")]
        let (linux, activator, wayland) = {
            use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
            let wayland = cc.display_handle().is_ok_and(|d| matches!(d.as_raw(), RawDisplayHandle::Wayland(_)));
            let activator = wayland.then(|| crate::wayland_activate::Activator::new(cc)).flatten();
            (crate::tray_linux::LinuxTray::spawn(tx.clone(), ctx.clone(), wayland), activator, wayland)
        };
        #[cfg(not(target_os = "linux"))]
        let wayland = false;
        let _ = ctx;
        let menu = MenuState { height: 400.0, ..Default::default() };
        Self {
            #[cfg(windows)]
            icon,
            #[cfg(target_os = "linux")]
            linux,
            #[cfg(target_os = "linux")]
            activator,
            wayland,
            rx,
            tx: Arc::new(Mutex::new(tx)),
            menu: Arc::new(Mutex::new(menu)),
            created: false,
        }
    }

    /// A tray icon is showing, so the window can go to the tray.
    pub fn available(&self) -> bool {
        #[cfg(windows)]
        {
            self.icon.is_some()
        }
        #[cfg(target_os = "linux")]
        {
            self.linux.as_ref().is_some_and(|l| l.available())
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            false
        }
    }

    /// Ask the shell to display a notification on the existing icon.
    #[cfg(windows)]
    pub fn notify(&self, title: &str, body: &str) -> bool {
        use windows_sys::Win32::UI::Shell::{
            NIF_GUID, NIF_INFO, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
        };
        let Some((icon, guid)) = &self.icon else { return false };
        // An empty szInfo tells Windows to dismiss the previous notification.
        let (title, body) = if body.trim().is_empty() { (i18n::BRAND, title) } else { (title, body) };
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: icon.window_handle(),
            uFlags: NIF_GUID | NIF_INFO,
            guidItem: windows_sys::core::GUID::from_u128(*guid),
            dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
            szInfoTitle: notification_text(title),
            szInfo: notification_text(body),
            ..Default::default()
        };
        // SAFETY: the tray owns the HWND and both buffers live through this call.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
    }

    /// The main window is a Wayland window.
    pub fn wayland(&self) -> bool {
        self.wayland
    }

    pub fn activate_window(&self, frame: &mut eframe::Frame, token: Option<String>) {
        #[cfg(target_os = "linux")]
        if self.wayland && let Some(token) = token {
            if frame.is_window_attached() {
                if let Some(activator) = &self.activator {
                    activator.activate(frame, &token);
                }
            } else {
                frame.set_window_activation_token(token);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (frame, token);
    }

    /// Open the menu with its bottom-right corner at `at` (for previews).
    pub fn open_menu(&self, at: Pos2) {
        let mut m = self.menu.lock().unwrap();
        m.anchor = at;
        m.work_area = None;
        m.target_ppp = None;
        m.refresh = true;
        m.open = true;
        m.had_focus = false;
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> Vec<TrayEvent> {
        let mut out = Vec::new();
        for event in self.rx.try_iter() {
            match event.command {
                TrayCmd::Menu(x, y) => {
                    let cursor = pos2(x as f32, y as f32);
                    #[cfg(windows)]
                    let monitor = tray_monitor(cursor, ctx.zoom_factor());
                    #[cfg(not(windows))]
                    let monitor: Option<(Rect, f32)> = None;
                    let mut m = self.menu.lock().unwrap();
                    m.work_area = monitor.map(|(work, _)| work);
                    m.target_ppp = monitor.map(|(_, ppp)| ppp);
                    m.anchor = cursor / m.target_ppp.unwrap_or_else(|| ctx.pixels_per_point());
                    m.refresh = true;
                    m.open = true;
                    m.had_focus = false;
                    ctx.request_repaint_of(ViewportId::from_hash_of(MENU_ID));
                }
                _ => out.push(event),
            }
        }
        out
    }
}

/// Keep the menu window alive (hidden when closed) and feed it fresh data.
pub fn show(app: &mut SteamApp, ctx: &egui::Context) {
    // Linux: the desktop draws the menu; just keep its contents current.
    // (A "hidden" viewport would show there as an empty black window.)
    #[cfg(target_os = "linux")]
    {
        let d = snapshot(app);
        let info = crate::tray_linux::MenuInfo { signed_in: d.signed_in, name: d.name, state: d.me.state, online: d.online, download: d.download, language: format!("{:?}", i18n::language()) };
        if let Some(l) = &mut app.tray.linux {
            l.set_info(info);
        }
    }
    if !cfg!(windows) {
        return;
    }
    let menu_id = ViewportId::from_hash_of(MENU_ID);
    let (open, pos, size) = {
        let mut m = app.tray.menu.lock().unwrap();
        let account = app.state.steam_id;
        if m.account != account {
            // Never leave the previous account's shortcuts clickable.
            if !m.refresh {
                m.open = false;
            }
            m.account = account;
            m.avatar = None;
            m.data = MenuData::default();
            #[cfg(windows)]
            m.recent.clear();
        }
        if m.open {
            m.data = snapshot(app);
            if m.refresh {
                m.reset_scroll = true;
                m.refresh = false;
                #[cfg(windows)]
                if account != 0 {
                    // Refresh once per opening, never on a hidden-window tick.
                    m.recent = crate::recent::games(app).into_iter().map(|g| TrayGame {
                        id: g.id,
                        name: g.name.replace(['\n', '\r', '\t'], " "),
                        // LocalArt and egui cache the icon by URI across frames.
                        icon: g.icon.as_deref().map(crate::local_art::uri),
                    }).collect();
                    m.height = 420.0 + if m.recent.is_empty() { 0.0 } else { 35.0 + 35.0 * m.recent.len() as f32 };
                    if m.avatar.is_none() && !app.local.steam_root.as_os_str().is_empty()
                        && let Some(bytes) = crate::profile_activity::avatar(&app.local.steam_root, account)
                    {
                        let uri = format!("bytes://ruststeam/profile/{account}.png");
                        ctx.include_bytes(uri.clone(), bytes);
                        m.avatar = Some(uri);
                    }
                }
                ctx.request_repaint_of(menu_id);
            }
        }
        let work = m.work_area.unwrap_or_else(|| {
            let size = ctx.input(|i| i.viewport().monitor_size).unwrap_or_else(|| ctx.content_rect().size());
            Rect::from_min_size(Pos2::ZERO, size)
        });
        let rect = menu_rect(m.anchor, work, m.height);
        // OuterPosition is converted using the tray window's *current* DPI,
        // which may still be that of the previous monitor on the first frame.
        let current_ppp = ctx.input(|i| i.raw.viewports.get(&menu_id).and_then(|v| v.native_pixels_per_point))
            .map(|native| native * ctx.zoom_factor()).unwrap_or_else(|| ctx.pixels_per_point());
        let pos = rect.min * (m.target_ppp.unwrap_or(current_ppp) / current_ppp);
        (m.open, pos, rect.size())
    };
    // Created hidden right away, so even the first right-click is instant.
    app.tray.created = true;
    let builder = ViewportBuilder::default()
        .with_title(i18n::BRAND)
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_visible(open)
        .with_position(pos)
        .with_inner_size(size);
    let (menu, tx) = (app.tray.menu.clone(), app.tray.tx.clone());
    ctx.show_viewport_deferred(menu_id, builder, move |ui, _| {
        let mut m = menu.lock().unwrap();
        if !m.open || m.refresh {
            return;
        }
        let focused = ui.input(|i| i.viewport().focused);
        if !m.had_focus {
            if focused == Some(true) {
                m.had_focus = true;
            } else {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                ui.ctx().request_repaint();
            }
        }
        let mut close = (m.had_focus && focused == Some(false)) || ui.input(|i| i.key_pressed(egui::Key::Escape));
        let t = &m.data.theme;
        let mut picked = None;
        let mut used = 0.0;
        // Fill the whole window (Windows rounds its corners itself); a rounded
        // shape inside a see-through window left light edges at the corners.
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.chrome)).show(ui, |ui| {
            let rect = ui.max_rect();
            ui.painter().rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(8.0)).layout(egui::Layout::top_down(egui::Align::Min)));
            let mut list = egui::ScrollArea::vertical().id_salt(("tray-items", m.account)).auto_shrink([false, true]);
            if m.reset_scroll {
                list = list.vertical_scroll_offset(0.0);
            }
            let output = list.show(&mut c, |ui| contents(&m, ui, t));
            picked = output.inner;
            used = output.content_size.y + 20.0;
        });
        m.reset_scroll = false;
        // Fit the window to what was drawn (UI zoom, languages…).
        if (used - m.height).abs() > 1.0 {
            m.height = used;
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        if let Some(cmd) = picked {
            let _ = tx.lock().unwrap().send(cmd.into());
            close = true;
        }
        if close {
            m.open = false;
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
    });
}

fn snapshot(app: &SteamApp) -> MenuData {
    let me = app.state.persona(app.state.steam_id);
    MenuData {
        signed_in: app.state.steam_id != 0,
        name: if app.state.persona_name.is_empty() { me.name.clone() } else { app.state.persona_name.clone() },
        me,
        online: app.state.online_friend_count(),
        download: app.state.downloads.values().find(|d| !matches!(d.phase, model::DownloadPhase::Done | model::DownloadPhase::Failed)).map(|d| {
            let pct = d.disk_done as f64 * 100.0 / d.disk_total.max(1) as f64;
            format!("{pct:.0}%")
        }),
        theme: app.prefs.theme.clone(),
    }
}

fn contents(menu: &MenuState, ui: &mut Ui, t: &Theme) -> Option<TrayCmd> {
    let d = &menu.data;
    let mut picked = None;
    // Who's signed in, and status dots.
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        if d.signed_in {
            let status = crate::shell::status_color(t, &d.me);
            if let Some(uri) = &menu.avatar {
                w::avatar(ui, t, uri, 34.0, Some(status));
            } else {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 17.0, t.raised);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icons::USER, w::font(19.0), t.text);
                ui.painter().circle_filled(r.right_bottom() - Vec2::splat(5.0), 4.0, status);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(egui::Label::new(w::text_semibold(&d.name, 14.0, t.text)).truncate());
                ui.label(w::text(i18n::tr_dyn(d.me.state.label()), 12.0, crate::shell::status_color(t, &d.me)));
            });
        } else {
            w::logo(ui, t, 26.0);
            ui.label(w::text_semibold(i18n::BRAND, 14.0, t.text));
        }
    });
    if d.signed_in {
        ui.add_space(6.0);
        // Statuses in a 2×2 grid, with their full names.
        let states = [(PersonaState::Online, t.online), (PersonaState::Away, t.away), (PersonaState::Busy, t.danger), (PersonaState::Invisible, t.text_faint)];
        for pair in states.chunks(2) {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                let cell = (ui.available_width() - 8.0) / 2.0;
                for (s, color) in pair {
                    let on = d.me.state == *s;
                    let (r, resp) = ui.allocate_exact_size(vec2(cell, 26.0), Sense::click());
                    let hover = resp.hovered();
                    ui.painter().rect_filled(r, CornerRadius::same(13), if on { color.gamma_multiply(0.2) } else if hover { t.surface_hover } else { t.raised });
                    ui.painter().circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, *color);
                    let label = i18n::tr_dyn(s.label());
                    ui.painter().text(pos2(r.left() + 22.0, r.center().y), Align2::LEFT_CENTER, &label, w::font_medium(11.5), if on { t.text } else { t.text_dim });
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        picked = Some(TrayCmd::Status(*s));
                    }
                }
            });
        }
    }
    ui.add_space(6.0);
    separator(ui, t);
    #[cfg(windows)]
    if d.signed_in && !menu.recent.is_empty() {
        ui.label(w::text_semibold(t!("Recent games"), 12.0, t.text_dim));
        for game in &menu.recent {
            if let Some(cmd) = game_row(ui, t, menu.account, game) {
                picked = Some(cmd);
            }
        }
        separator(ui, t);
    }
    let items: [(&str, &str, TrayCmd); 7] = [
        (icons::STORE, t!("Store"), TrayCmd::Page("store")),
        (icons::BOOKS, t!("Library"), TrayCmd::Page("library")),
        (icons::CHATS, t!("Community"), TrayCmd::Page("community_home")),
        (icons::USERS, t!("Friends"), TrayCmd::Friends),
        (icons::USER_CIRCLE, t!("Profile"), TrayCmd::Page("profile")),
        (icons::DOWNLOAD, t!("Downloads"), TrayCmd::Page("downloads")),
        (icons::GEAR, t!("Settings"), TrayCmd::Page("settings")),
    ];
    for (icon, label, cmd) in items {
        let extra = match cmd {
            TrayCmd::Friends => (d.online > 0).then(|| t!("{n} online", n = d.online)),
            TrayCmd::Page("downloads") => d.download.clone(),
            _ => None,
        };
        if row(ui, t, icon, label, extra.as_deref(), t.text) {
            picked = Some(cmd);
        }
    }
    separator(ui, t);
    if row(ui, t, icons::POWER, t!("Exit RustSteam"), None, t.danger) {
        picked = Some(TrayCmd::Exit);
    }
    picked
}

fn separator(ui: &mut Ui, t: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(r.x_range().shrink(6.0), r.center().y, Stroke::new(1.0, t.border));
}

fn row_response(ui: &mut Ui, t: &Theme) -> (Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.has_focus(), 0.08);
    if hover > 0.0 {
        ui.painter().rect_filled(r, CornerRadius::same(6), t.surface_hover.gamma_multiply(hover));
    }
    (r, resp.on_hover_cursor(egui::CursorIcon::PointingHand))
}

#[cfg(windows)]
fn game_row(ui: &mut Ui, t: &Theme, account: model::SteamId, game: &TrayGame) -> Option<TrayCmd> {
    ui.push_id((account, game.id), |ui| {
        let (r, resp) = row_response(ui, t);
        if ui.is_rect_visible(r) {
            let icon = Rect::from_center_size(pos2(r.left() + 16.0, r.center().y), Vec2::splat(21.0));
            if !game.icon.as_ref().is_some_and(|uri| w::paint_cover(ui, icon, uri, CornerRadius::same(4))) {
                ui.painter().text(icon.center(), Align2::CENTER_CENTER, icons::CONTROLLER, w::font(18.0), t.accent);
            }
            let mut job = egui::text::LayoutJob::simple_singleline(game.name.clone(), w::font_medium(13.5), t.text);
            job.wrap.max_width = (r.width() - 66.0).max(1.0);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let title = ui.painter().layout_job(job);
            let truncated = title.elided;
            ui.painter().galley(pos2(r.left() + 34.0, r.center().y - title.size().y / 2.0), title, t.text);
            let color = if resp.hovered() || resp.has_focus() { t.play } else { t.text_faint };
            ui.painter().text(pos2(r.right() - 16.0, r.center().y), Align2::CENTER_CENTER, icons::PLAY, w::font(14.0), color);
            if truncated {
                resp.clone().on_hover_text(&game.name);
            }
        }
        resp.clicked().then_some(TrayCmd::Play { account, id: game.id })
    }).inner
}

fn row(ui: &mut Ui, t: &Theme, icon: &str, label: &str, extra: Option<&str>, color: Color32) -> bool {
    let (r, resp) = row_response(ui, t);
    let p = ui.painter();
    p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, icon, w::font(15.0), if color == t.text { t.accent } else { color });
    p.text(pos2(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, label, w::font_medium(13.5), color);
    if let Some(extra) = extra {
        p.text(pos2(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER, extra, w::font(12.0), t.text_dim);
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn tray_notifications_are_terminated_at_character_boundaries() {
        assert_eq!(notification_text::<4>("é🙂x"), [233, 0xd83d, 0xde42, 0]);
        assert_eq!(notification_text::<3>("é🙂"), [233, 0, 0]);
        assert_eq!(notification_text::<4>("a\0b"), [97, 32, 98, 0]);
        assert_eq!(notification_text::<256>(&"x".repeat(300))[255], 0);
    }

    #[test]
    fn tray_fits_secondary_monitor_and_respects_taskbar() {
        let work = Rect::from_min_max(pos2(-1920.0, 60.0), pos2(0.0, 1080.0));
        for ppp in [1.0, 1.5, 2.0] {
            for pointer in [pos2(-1910.0, 25.0), pos2(-20.0, 1090.0)] {
                let area = work / ppp;
                let rect = menu_rect(pointer / ppp, area, 640.0);
                assert!(area.contains_rect(rect));
                assert_eq!(rect.height(), 640.0_f32.min(area.height()));
                assert!(rect.left() < 0.0);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn tray_click_keeps_game_and_account_together_even_for_long_titles() {
        let ctx = egui::Context::default();
        ui::install_fonts(&ctx);
        let theme = Theme::default();
        let game = TrayGame { id: 42, name: "Un jeu avec un très long nom ".repeat(15), icon: None };
        let area = Rect::from_min_size(Pos2::ZERO, vec2(MENU_W - 16.0, 50.0));
        let frame = |account, events| {
            let mut picked = None;
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(area), events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    picked = game_row(ui, &theme, account, &game);
                    assert!(area.contains_rect(ui.min_rect()));
                });
            });
            output.textures_delta.clear();
            picked
        };
        let click = |account, pressed| {
            let pos = pos2(area.right() - 16.0, 16.0);
            frame(account, vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
            ])
        };
        assert!(frame(10, vec![]).is_none());
        assert!(click(10, true).is_none());
        assert!(matches!(click(10, false), Some(TrayCmd::Play { account: 10, id: 42 })));
        assert!(click(10, true).is_none());
        assert!(click(20, false).is_none(), "ignore clicks spanning an account change");
    }
}
