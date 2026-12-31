//! One authenticated lookup per game. No profile enumeration or disk cache.

use model::{AppId, SteamId};
use proto::{CPlayerGetFriendsGameplayInfoRequest, CPlayerGetFriendsGameplayInfoResponse};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FriendGame {
    pub steam_id: SteamId,
    /// Only Steam's explicit list of owners establishes ownership.
    pub owns: bool,
    pub playing: bool,
    /// Lifetime minutes. Steam can disclose ownership while hiding playtime.
    pub minutes: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub received: Instant,
    pub result: Result<Arc<[FriendGame]>, String>,
}

pub(crate) async fn load(conn: &net::Connection, app_id: AppId) -> Result<Arc<[FriendGame]>, String> {
    let request = CPlayerGetFriendsGameplayInfoRequest {
        appid: Some(app_id),
        include_family_licenses: Some(false),
    };
    let response = conn
        .call("Player.GetFriendsGameplayInfo#1", &request)
        .await
        .map_err(|error| error.to_string())?;
    Ok(merge(response))
}

fn merge(response: CPlayerGetFriendsGameplayInfoResponse) -> Arc<[FriendGame]> {
    let mut by_friend = HashMap::<SteamId, FriendGame>::new();
    // The groups overlap. A wish or a past play session alone is no proof of a license.
    for (group, owns, playing) in [
        (response.owns, true, false),
        (response.in_game, false, true),
        (response.played_recently, false, false),
        (response.played_ever, false, false),
    ] {
        for info in group {
            let Some(steam_id) = info.steamid.filter(|&id| id != 0) else {
                continue;
            };
            let row = by_friend.entry(steam_id).or_insert(FriendGame {
                steam_id,
                ..Default::default()
            });
            row.owns |= owns;
            row.playing |= playing;
            // minutes_played is recent activity, never a substitute for the lifetime total.
            row.minutes = row.minutes.max(info.minutes_played_forever);
        }
    }
    let mut rows: Vec<_> = by_friend.into_values().collect();
    rows.sort_unstable_by_key(|r| (!r.owns, std::cmp::Reverse(r.minutes), r.steam_id));
    rows.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, Link, State};
    use proto::c_player_get_friends_gameplay_info_response::FriendsGameplayInfo;

    fn friend(id: SteamId, minutes: Option<u32>) -> FriendsGameplayInfo {
        FriendsGameplayInfo {
            steamid: Some(id),
            minutes_played: Some(12),
            minutes_played_forever: minutes,
        }
    }

    #[test]
    fn overlapping_groups_keep_one_owner_and_the_lifetime_total() {
        let rows = merge(CPlayerGetFriendsGameplayInfoResponse {
            owns: vec![friend(3, None), friend(1, Some(0)), friend(2, None)],
            in_game: vec![friend(3, Some(734))],
            played_recently: vec![friend(3, None)],
            played_ever: vec![friend(3, Some(730)), friend(4, Some(948))],
            in_wishlist: vec![friend(5, None)],
            ..Default::default()
        });
        assert_eq!(
            &*rows,
            &[
                FriendGame {
                    steam_id: 3,
                    owns: true,
                    playing: true,
                    minutes: Some(734)
                },
                FriendGame {
                    steam_id: 1,
                    owns: true,
                    playing: false,
                    minutes: Some(0)
                },
                FriendGame {
                    steam_id: 2,
                    owns: true,
                    playing: false,
                    minutes: None
                },
                FriendGame {
                    steam_id: 4,
                    owns: false,
                    playing: false,
                    minutes: Some(948)
                },
            ]
        );
    }

    #[test]
    fn ignores_missing_ids_and_wishlist_only_entries() {
        let rows = merge(CPlayerGetFriendsGameplayInfoResponse {
            owns: vec![friend(0, None), FriendsGameplayInfo::default()],
            in_wishlist: vec![friend(9, Some(50))],
            ..Default::default()
        });
        assert!(rows.is_empty());
    }

    #[test]
    fn game_cache_rejects_late_replies_after_switch_or_disconnect() {
        let mut state = State {
            steam_id: 1,
            ..State::default()
        };
        let event = Event::GameFriends {
            steam_id: 1,
            app_id: 42,
            result: Ok(Arc::from([])),
        };
        state.apply(&event);
        assert!(state.game_friends.get(&42).is_some());
        assert!(state.game_friends.get(&43).is_none());
        state.apply(&Event::LoggedIn {
            steam_id: 2,
            account: String::new(),
        });
        state.apply(&event);
        assert!(state.game_friends.get(&42).is_none());
        state.apply(&Event::LoggedIn {
            steam_id: 1,
            account: String::new(),
        });
        state.apply(&event);
        state.apply(&Event::Link(Link::Offline));
        state.apply(&event);
        assert!(state.game_friends.get(&42).is_none());
    }
}
