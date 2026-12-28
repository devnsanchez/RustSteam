//! Preferences that belong to a Steam account. Use the authenticated SteamID,
//! including for offline sessions, never the name selected in the account picker.

use super::{Action, Event, Prefs, Registry, SteamApp};
use model::SteamId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct ProfileSettings {
    extensions: HashMap<String, String>,
    disabled: Vec<String>,
    favorite_friends: Vec<SteamId>,
    page: String,
}

impl Prefs {
    fn snapshot_profile(&mut self, id: SteamId, registry: &Registry) {
        self.profiles.insert(
            id,
            ProfileSettings {
                extensions: registry.save_all().into_iter().collect(),
                disabled: self.disabled.clone(),
                favorite_friends: self.favorite_friends.clone(),
                page: self.page.clone(),
            },
        );
    }

    #[cfg(windows)]
    pub(crate) fn hidden_for_startup(&self, id: SteamId) -> std::collections::BTreeSet<model::AppId> {
        #[derive(Deserialize)]
        struct Visibility {
            hidden: std::collections::BTreeSet<model::AppId>,
        }
        self.profiles.get(&id)
            .and_then(|p| p.extensions.get("library"))
            .and_then(|s| serde_json::from_str::<Visibility>(s).ok())
            .map(|v| v.hidden)
            .unwrap_or_default()
    }

    fn restore_profile(&mut self, id: SteamId, registry: &mut Registry) {
        let empty = ProfileSettings::default();
        let profile = self.profiles.get(&id).unwrap_or(&empty);
        self.favorite_friends.clone_from(&profile.favorite_friends);
        self.disabled.clone_from(&profile.disabled);
        self.page = if profile.page.is_empty() {
            "library".into()
        } else {
            profile.page.clone()
        };
        for ext in &self.disabled {
            registry.set_enabled(ext, false);
        }
        // Loading an empty library also clears process-wide game overrides
        // that the previous user's library published to the client.
        if !profile.extensions.contains_key("library") {
            registry.load("library", "{}");
        }
        for (ext, data) in &profile.extensions {
            registry.load(ext, data);
        }
    }
}

fn changed_profile(current: SteamId, event: &Event) -> Option<SteamId> {
    let target = match event {
        Event::LoggedIn { steam_id, .. } => *steam_id,
        Event::LoggedOut { .. } | Event::LoginFailed(_) => 0,
        _ => return None,
    };
    // The engine also emits LoggedIn after a reconnect of the same session.
    (target != current).then_some(target)
}

impl SteamApp {
    pub(super) fn save_profile(&mut self) {
        if self.state.steam_id != 0 && !self.demo {
            self.prefs
                .snapshot_profile(self.state.steam_id, &self.registry);
        }
    }

    /// Run before State::apply clears the outgoing ID and before the library
    /// receives LoggedIn and begins syncing collections with Steam.
    pub(super) fn profile_event(
        &mut self,
        ctx: &egui::Context,
        event: &Event,
        actions: &mut Vec<Action>,
    ) {
        let Some(target) = changed_profile(self.state.steam_id, event) else {
            return;
        };
        if self.state.steam_id != 0 {
            self.save_profile();
            self.registry = Registry::default();
            self.state = Default::default();
            self.prefs.favorite_friends.clear();
            self.prefs.disabled.clear();
            self.prefs.page = "library".into();
            self.overlay.reset_profile(ctx);
            self.bigpicture.reset_profile(ctx);
            self.friends_window = Default::default();
            self.friend_dialog = None;
            self.friend_filter.clear();
            self.back.clear();
            self.forward.clear();
            self.current_arg = None;
            self.toasts.clear();
            self.activate = None;
            self.cart_count = None;
            self.confirm_exit = false;
            self.launch_popup = None;
            self.anti_cheat_notices.clear();
            self.pending_links.clear();
            actions.clear();
            // egui stores attachment drafts, image previews and text undo
            // buffers separately from the page that created them.
            ctx.data_mut(|data| data.clear());
            crate::chrome::set_system_frame(ctx, self.prefs.system_title_bar);
        }
        if target != 0 {
            let mut registry = crate::builtin::registry(
                self._rt.handle().clone(),
                ctx.clone(),
                self.flags.clone(),
                self.themes.clone(),
                self.library_layout.clone(),
                if self.demo { 0 } else { target },
            );
            // Never open a real profile's data in a demonstration.
            self.prefs
                .restore_profile(if self.demo { 0 } else { target }, &mut registry);
            self.registry = registry;
            if let Some((page, arg)) = self.startup_page.take() {
                self.go(page, arg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use extensions::{Extension, Manifest};

    #[derive(Default)]
    struct SampleLibrary(String);

    impl Extension for SampleLibrary {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "library",
                ..Manifest::DEFAULT
            }
        }

        fn save(&self) -> Option<String> {
            Some(self.0.clone())
        }

        fn load(&mut self, data: &str) {
            self.0 = data.to_owned();
        }
    }

    #[test]
    fn account_switch_restores_only_the_selected_profile() {
        let mut prefs = Prefs::default();
        let mut registry = Registry::default();
        registry.register(SampleLibrary("one".into()));
        prefs.language = Some("fr".into());
        prefs.favorite_friends.push(77);
        prefs.disabled.push("reviews".into());
        prefs.page = "community".into();
        prefs.snapshot_profile(11, &registry);
        prefs.restore_profile(22, &mut registry);
        assert_eq!(registry.save_all()[0].1, "{}");
        assert!(prefs.disabled.is_empty() && prefs.favorite_friends.is_empty());
        assert_eq!(prefs.page, "library");
        prefs.favorite_friends.push(88);
        registry.load("library", "two");
        prefs.snapshot_profile(22, &registry);
        let json = serde_json::to_string(&prefs).unwrap();
        let mut restored: Prefs = serde_json::from_str(&json).unwrap();
        assert!(restored.favorite_friends.is_empty());
        restored.restore_profile(11, &mut registry);
        assert_eq!(restored.language.as_deref(), Some("fr"));
        assert_eq!(restored.favorite_friends, vec![77]);
        assert_eq!(restored.disabled, vec!["reviews"]);
        assert_eq!(restored.page, "community");
        assert_eq!(registry.save_all()[0].1, "one");
        restored.restore_profile(22, &mut registry);
        assert_eq!(restored.favorite_friends, vec![88]);
        assert_eq!(registry.save_all()[0].1, "two");
    }

    #[test]
    fn account_switch_ignores_reconnect_and_compares_ids_instead_of_names() {
        let login = Event::LoggedIn {
            steam_id: 11,
            account: "same".into(),
        };
        assert_eq!(changed_profile(0, &login), Some(11));
        assert_eq!(changed_profile(11, &login), None);
        assert_eq!(changed_profile(22, &login), Some(11));
        assert_eq!(
            changed_profile(
                11,
                &Event::LoggedOut {
                    reason: "test".into()
                }
            ),
            Some(0)
        );
    }
}
