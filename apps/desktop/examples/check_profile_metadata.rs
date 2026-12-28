//! Read-only smoke test. Reports counts, never personal profile information.
#[path = "../src/profile_activity.rs"]
mod profile_activity;
#[path = "../src/profile_titles.rs"]
mod profile_titles;

fn main() {
    let root = local::find_steam_root().expect("Steam root");
    let mut state = local::load(Some(root.clone())).expect("Steam library");
    let mut titles = profile_titles::read(&root);
    for game in &state.games {
        if profile_titles::useful_name(&game.name) {
            titles.insert(game.app_id, game.name.clone());
        }
    }
    let saved = client::store::load();
    let mut libraries = 0;
    for a in &saved {
        let cached = profile_titles::library(a.steam_id);
        libraries += usize::from(!cached.is_empty());
        titles.extend(cached);
    }
    println!("remembered={} cached_libraries={libraries}", saved.len());
    let (mut pictures, mut active, mut entries, mut named) = (0, 0, 0, 0);
    for profile in state.accounts.clone() {
        let id = profile.steam_id;
        pictures += usize::from(profile_activity::avatar(&root, id).is_some());
        let activity = profile_activity::read(&root, id);
        active += usize::from(activity.count > 0);
        entries += activity.count;
        named += activity
            .recent
            .iter()
            .filter(|(app, _, _)| titles.contains_key(app))
            .count();
        profile_activity::select(&mut state, id);
        for game in &state.games {
            let minutes = activity
                .recent
                .iter()
                .find(|(app, _, _)| *app == game.app_id)
                .map_or(0, |row| row.2);
            assert_eq!(minutes, game.playtime_minutes.unwrap_or_default());
        }
    }
    println!(
        "profiles={} avatars={pictures} histories={active} entries={entries} named={named} libraries={}",
        state.accounts.len(),
        state.libraries.len()
    );
}
