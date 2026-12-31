//! Shared game page for the library, store and Big Picture.

use client::{Command, State, game_friends::FriendGame as Row, state::Phase};
use egui::{Align, Align2, Id, Layout, Sense, Ui, vec2};
use extensions::Ctx;
use i18n::t;
use model::{AppId, Persona, Relationship, art};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use ui::{Theme, icons, widgets as w};

const PREVIEW: usize = 5;
const FRESH: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(35);

#[derive(Default)]
pub(crate) struct View {
    pub rows: Vec<Row>,
    pub message: Option<String>,
    loading: bool,
}

fn pending_id(state: &State, id: AppId) -> Id {
    Id::unique(("friends-gameplay", state.steam_id, id))
}

fn rows(state: &State, id: AppId, data: &[Row]) -> Vec<Row> {
    let mut rows = Vec::with_capacity(data.len());
    let mut playing = HashSet::new();
    for mut row in data.iter().copied() {
        if row.steam_id == state.steam_id || state.friends.get(&row.steam_id) != Some(&Relationship::Friend) {
            continue;
        }
        // A partial persona may carry a name but no game yet.
        if let Some(active) = state.personas.get(&row.steam_id).and_then(|p| p.game_app_id) {
            row.playing = active == id;
        }
        if row.playing {
            playing.insert(row.steam_id);
        }
        rows.push(row);
    }
    // Keep live presence visible even during loading or if Steam withholds the game list.
    for friend in state.friends_playing(id) {
        if friend.steam_id != state.steam_id && !playing.contains(&friend.steam_id) {
            rows.push(Row {
                steam_id: friend.steam_id,
                playing: true,
                ..Default::default()
            });
        }
    }
    rows.sort_by_key(|r| !r.playing);
    rows
}

pub(crate) fn view(ui: &Ui, state: &State, id: AppId, send: impl FnOnce(Command)) -> View {
    if id == 0 || state.steam_id == 0 || state.phase != Phase::LoggedIn {
        return View::default();
    }
    let key = pending_id(state, id);
    if !state.online() {
        ui.data_mut(|d| d.remove::<Instant>(key));
        return View {
            message: Some(t!("Offline").into()),
            ..View::default()
        };
    }
    let snapshot = state.game_friends.get(&id);
    let pending = ui.data_mut(|d| {
        let sent = d.get_temp::<Instant>(key)?;
        if snapshot.is_some_and(|s| s.received >= sent) || sent.elapsed() >= RETRY {
            d.remove::<Instant>(key);
            return None;
        }
        Some(sent)
    });
    let due = snapshot.is_none_or(|s| s.received.elapsed() >= if s.result.is_err() { RETRY } else { FRESH });
    if due && pending.is_none() {
        ui.data_mut(|d| d.insert_temp(key, Instant::now()));
        send(Command::LoadGameFriends { app_id: id });
    }
    let result = snapshot.map(|s| &s.result);
    let rows = rows(state, id, result.and_then(|r| r.as_deref().ok()).unwrap_or_default());
    let loading = pending.is_some() || due;
    let message = match result {
        None => Some(t!("Loading…")),
        Some(Err(_)) if loading => Some(t!("Loading…")),
        Some(Err(_)) => Some(t!("Steam could not load your friends’ playtime.")),
        Some(Ok(_)) if rows.is_empty() => Some(t!("No friend activity visible for this game.")),
        _ => None,
    };
    View {
        rows,
        message: message.map(str::to_owned),
        loading,
    }
}

pub(crate) fn duration(minutes: Option<u32>) -> String {
    let Some(m) = minutes else { return "—".into() };
    if m < 60 {
        return t!("{n} min", n = m);
    }
    let mut text = t!("{n} hrs", n = m / 60);
    if m % 60 != 0 {
        text.push(' ');
        text.push_str(&t!("{n} min", n = m % 60));
    }
    text
}

pub(crate) fn status(row: &Row) -> &'static str {
    match (row.owns, row.playing) {
        (true, true) => t!("Owns · In game"),
        (true, false) => t!("Owns this game"),
        (false, true) => t!("In game"),
        (false, false) => t!("Has played"),
    }
}

pub(super) fn card(ui: &mut Ui, t: &Theme, ctx: &mut Ctx, id: AppId) {
    let state = ctx.state;
    let view = view(ui, state, id, |cmd| ctx.send(cmd));
    if view.rows.is_empty() && view.message.is_none() {
        return;
    }
    let key = pending_id(state, id);
    w::card(t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(w::text_semibold(t!("Friends"), 15.0, t.text))
                .on_hover_text(t!("Only information shared by your friends on Steam is visible."));
            let owners = view.rows.iter().filter(|r| r.owns).count();
            if owners > 0 {
                let count = if owners == 1 {
                    t!("1 owner").to_owned()
                } else {
                    t!("{n} owners", n = owners)
                };
                ui.add(egui::Label::new(w::text(count, 12.0, t.text_dim)).truncate());
            }
            if state.online() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if view.loading {
                        ui.add(egui::Spinner::new().size(15.0));
                    } else if w::icon_button_sized(ui, t, icons::REFRESH, t!("Refresh"), false, 0, 24.0).clicked() {
                        ui.data_mut(|d| d.insert_temp(key, Instant::now()));
                        ctx.send(Command::LoadGameFriends { app_id: id });
                    }
                });
            }
        });
        if let Some(message) = view.message {
            ui.label(w::text(message, 13.0, t.text_dim));
        }
        let expanded_id = key.with("all");
        let expanded = ui.data(|d| d.get_temp::<bool>(expanded_id).unwrap_or_default());
        let limit = if expanded { view.rows.len() } else { PREVIEW };
        for row in view.rows.iter().take(limit) {
            if friend_row(ui, t, state, row) {
                ctx.navigate("profile", Some(row.steam_id.to_string()));
            }
        }
        if view.rows.len() > PREVIEW {
            let label = if expanded {
                t!("Show less").to_owned()
            } else {
                format!("{} ({})", t!("Show all"), view.rows.len())
            };
            if w::button(ui, t, None, &label, w::Kind::Ghost, w::Size::Sm).clicked() {
                ui.data_mut(|d| d.insert_temp(expanded_id, !expanded));
            }
        }
    });
}

fn friend_row(ui: &mut Ui, t: &Theme, state: &State, row: &Row) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let friend = state.personas.get(&row.steam_id);
    let name = friend.map_or_else(|| row.steam_id.to_string(), Persona::display_name);
    let time = duration(row.minutes);
    let color = if row.playing { t.in_game } else { t.text_dim };
    if response.hovered() {
        ui.painter().rect_filled(rect, t.corner_small(), t.surface_hover);
    }
    let inner = rect.shrink2(vec2(4.0, 3.0));
    let mut line = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    w::avatar(
        &mut line,
        t,
        &art::avatar(friend.and_then(|p| p.avatar_hash.as_deref())),
        32.0,
        row.playing.then_some(t.in_game),
    );
    let time_rect = ui.painter().text(
        inner.right_center(),
        Align2::RIGHT_CENTER,
        &time,
        w::font_semibold(13.0),
        t.text,
    );
    let width = (time_rect.left() - line.cursor().left() - 6.0).max(0.0);
    line.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(egui::Label::new(w::text_medium(&name, 14.0, t.text)).truncate());
        ui.add(egui::Label::new(w::text(status(row), 12.0, color)).truncate());
    });
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.label(name);
            ui.label(status(row));
            ui.label(if row.minutes.is_some() {
                time.as_str()
            } else {
                t!("Playtime unavailable")
            });
            ui.label(t!("View profile"));
        })
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::{Event, Link};

    fn connected(steam_id: u64) -> State {
        State {
            steam_id,
            phase: Phase::LoggedIn,
            ..State::default()
        }
    }

    #[test]
    fn total_time_distinguishes_hidden_zero_minutes_and_hours() {
        assert_eq!(duration(None), "—");
        assert_eq!(duration(Some(0)), t!("{n} min", n = 0));
        assert_eq!(duration(Some(59)), t!("{n} min", n = 59));
        assert_eq!(duration(Some(60)), t!("{n} hrs", n = 1));
        assert_eq!(
            duration(Some(757)),
            format!("{} {}", t!("{n} hrs", n = 12), t!("{n} min", n = 37))
        );
    }

    #[test]
    fn presence_keeps_hours_without_granting_ownership_or_showing_former_friends() {
        let mut state = connected(1);
        for id in [2, 3, 4] {
            state.friends.insert(id, Relationship::Friend);
        }
        state.friends.insert(5, Relationship::RequestRecipient);
        for id in [3, 4, 5] {
            state.personas.insert(
                id,
                Persona {
                    steam_id: id,
                    game_app_id: Some(20),
                    ..Default::default()
                },
            );
        }
        let data = [1, 2, 3, 5, 6].map(|steam_id| Row {
            steam_id,
            minutes: Some(30),
            owns: true,
            playing: false,
        });
        let visible = rows(&state, 20, &data);
        assert_eq!(visible.iter().map(|r| r.steam_id).collect::<Vec<_>>(), [3, 4, 2]);
        assert!(visible[0].playing && visible[0].owns);
        assert_eq!(visible[0].minutes, Some(30));
        assert!(visible[1].playing && !visible[1].owns && visible[1].minutes.is_none());
        assert_eq!(rows(&state, 20, &[]).len(), 2);
    }

    #[test]
    fn a_partial_persona_keeps_steam_activity_until_another_game_is_known() {
        let mut state = connected(1);
        state.friends.insert(2, Relationship::Friend);
        let data = [Row {
            steam_id: 2,
            playing: true,
            ..Default::default()
        }];
        state.personas.insert(
            2,
            Persona {
                steam_id: 2,
                ..Default::default()
            },
        );
        assert!(rows(&state, 20, &data)[0].playing);
        state.personas.get_mut(&2).unwrap().game_app_id = Some(30);
        assert!(!rows(&state, 20, &data)[0].playing);
    }

    #[test]
    fn cards_share_requests_per_account_and_game_and_recover_from_errors() {
        let egui = egui::Context::default();
        let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let local = local::LocalState::default();
        let theme = Theme::default();
        let mut registry = extensions::Registry::default();
        let mut actions = Vec::new();
        let mut draw = |state: &State, app_id| {
            let mut ctx = Ctx::new(state, &local, &theme, 1.0, &client, &mut registry, &mut actions);
            let _ = egui.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(280.0);
                card(ui, &theme, &mut ctx, app_id);
            });
        };
        let mut state = connected(1);
        for _ in 0..3 {
            draw(&state, 20);
        }
        draw(&state, 30);
        draw(&connected(2), 20);
        for expected in [20, 30, 20] {
            assert!(matches!(commands.try_recv(), Ok(Command::LoadGameFriends { app_id }) if app_id == expected));
        }
        state.friends.insert(2, Relationship::Friend);
        state.personas.insert(
            2,
            Persona {
                steam_id: 2,
                name: "Test ".repeat(30),
                ..Default::default()
            },
        );
        let owner = Row {
            steam_id: 2,
            owns: true,
            minutes: Some(12345),
            ..Default::default()
        };
        state.apply(&Event::GameFriends {
            steam_id: 1,
            app_id: 20,
            result: Ok(vec![owner].into()),
        });
        draw(&state, 20);
        state.apply(&Event::GameFriends {
            steam_id: 1,
            app_id: 30,
            result: Err("offline".into()),
        });
        draw(&state, 30);
        assert!(commands.try_recv().is_err());
        state.game_friends.get_mut(&30).unwrap().received -= RETRY;
        draw(&state, 30);
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::LoadGameFriends { app_id: 30 })
        ));
        state.apply(&Event::Link(Link::Offline));
        draw(&state, 40);
        draw(&State::default(), 40);
        assert!(commands.try_recv().is_err());
    }
}
