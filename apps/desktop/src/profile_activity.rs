//! Read-only profile details cached by the local Steam client.

use std::cmp::Reverse;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub(crate) struct Activity {
    pub minutes: u64,
    pub count: usize,
    /// (AppID, last played in Unix seconds or zero, minutes played).
    pub recent: Vec<(u32, u64, u64)>,
}

pub(crate) fn read(root: &Path, id: u64) -> Activity {
    summarize(local::playtime(root, model::account_id(id)))
}

fn summarize(apps: impl IntoIterator<Item = (u32, local::Usage)>) -> Activity {
    let mut activity = Activity::default();
    for (app, usage) in apps {
        let last = usage.last_played.unwrap_or_default();
        let minutes = usage.playtime_minutes.unwrap_or_default();
        // Steam can record a launch before the first full minute of play.
        if app != 0 && (last > 0 || minutes > 0) {
            activity.minutes = activity.minutes.saturating_add(minutes);
            activity.recent.push((app, last, minutes));
        }
    }
    activity
        .recent
        .sort_unstable_by_key(|&(app, last, minutes)| (Reverse(last), Reverse(minutes), app));
    activity.count = activity.recent.len();
    activity
}

const MAX_AVATAR_BYTES: u64 = 1 << 20;

pub(crate) fn avatar(root: &Path, id: u64) -> Option<Vec<u8>> {
    let cache = root.join("config").join("avatarcache");
    ["png", "jpg", "jpeg", "webp"].into_iter().find_map(|ext| {
        let file = File::open(cache.join(format!("{id}.{ext}"))).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_AVATAR_BYTES {
            return None;
        }
        read_image(file)
    })
}

fn read_image(source: impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(MAX_AVATAR_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_AVATAR_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    use image::ImageFormat::{Jpeg, Png, WebP};
    if !matches!(reader.format(), Some(Png | Jpeg | WebP)) {
        return None;
    }
    // A small compressed file can still contain an enormous image.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 << 20);
    reader.limits(limits);
    reader.decode().ok()?;
    Some(bytes)
}

/// Replace, never merge, user-specific fields even if a game has no local history.
/// A manifest's LastPlayed can belong to a different Steam user.
pub(crate) fn select(state: &mut local::LocalState, id: u64) {
    let usage = if id == 0 || state.steam_root.as_os_str().is_empty() {
        Default::default()
    } else {
        local::playtime(&state.steam_root, model::account_id(id))
    };
    assign(state, usage);
}

fn assign(state: &mut local::LocalState, usage: std::collections::HashMap<u32, local::Usage>) {
    for game in &mut state.games {
        game.playtime_minutes = usage.get(&game.app_id).and_then(|u| u.playtime_minutes);
        game.last_played = usage.get(&game.app_id).and_then(|u| u.last_played);
    }
    state.steam_launch_options = usage
        .into_iter()
        .filter_map(|(id, u)| Some((id, u.launch_options?)))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_switch_clears_previous_launch_options_and_times() {
        let mut state = local::LocalState::default();
        state.games.push(model::InstalledGame {
            app_id: 7,
            name: "Example".into(),
            install_dir: Default::default(),
            library: Default::default(),
            size_on_disk: 0,
            last_updated: None,
            last_update_bytes: None,
            last_played: Some(800),
            playtime_minutes: Some(150),
            state: model::InstallState::Installed,
        });
        let mut first = usage(Some(100), Some(25));
        first.launch_options = Some("-demo".into());
        assign(&mut state, [(7, first)].into());
        assert_eq!(state.games[0].last_played, Some(100));
        assert_eq!(state.steam_launch_options[&7], "-demo");
        assign(&mut state, Default::default());
        assert_eq!(state.games[0].playtime_minutes, None);
        assert_eq!(state.games[0].last_played, None);
        assert!(state.steam_launch_options.is_empty());
    }

    fn usage(last_played: Option<u64>, playtime_minutes: Option<u64>) -> local::Usage {
        local::Usage {
            last_played,
            playtime_minutes,
            ..Default::default()
        }
    }

    #[test]
    fn includes_partial_history_and_sorts_deterministically() {
        let history = summarize([
            (7, usage(None, Some(99))),
            (2, usage(Some(20), Some(10))),
            (3, usage(Some(20), Some(15))),
            (4, usage(Some(30), None)),
            (1, usage(Some(20), Some(10))),
            (8, usage(Some(0), Some(0))),
            (9, local::Usage::default()),
        ]);
        assert_eq!(history.minutes, 134);
        assert_eq!(history.count, 5);
        assert_eq!(
            history.recent,
            [
                (4, 30, 0),
                (3, 20, 15),
                (1, 20, 10),
                (2, 20, 10),
                (7, 0, 99)
            ]
        );
    }

    #[test]
    fn empty_or_overflowing_history_is_safe() {
        assert_eq!(summarize([]).count, 0);
        let history = summarize([(1, usage(None, Some(u64::MAX))), (2, usage(None, Some(2)))]);
        assert_eq!(history.minutes, u64::MAX);
    }

    #[test]
    fn avatars_must_be_decodable_and_bounded() {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut bytes = png.into_inner();
        assert_eq!(
            read_image(bytes.as_slice()).as_deref(),
            Some(bytes.as_slice())
        );
        assert!(read_image(&bytes[..8]).is_none());
        assert!(read_image(b"invalid image".as_slice()).is_none());
        bytes.resize(MAX_AVATAR_BYTES as usize + 1, 0);
        assert!(read_image(bytes.as_slice()).is_none());
    }
}
