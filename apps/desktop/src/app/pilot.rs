//! Native commands. Run on RustSteam's event thread after session events have
//! been drained. Access only typed application state; never expose tokens,
//! arbitrary Steam links, command lines or paths to the transport.
use super::{Action, Command, Env, Phase, SteamApp};
use crate::builtin::{
    downloads::{DownloadSettings, Downloads},
    library::{Library, MainAction},
    settings::AppFlags,
    store::Store,
};
use model::{AppId, DownloadPhase, DownloadStatus};
use serde_json::{Value, json};
use std::sync::OnceLock;

type Reply = Result<Value, String>;

fn spec(action: &str, args: &Value) -> Result<(), String> {
    static SPECS: OnceLock<Vec<Value>> = OnceLock::new();
    let specs = SPECS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../rustpilot.json"))
            .expect("catalogue RustPilot")
    });
    let fields = specs
        .iter()
        .find(|c| c["name"] == action)
        .and_then(|c| c["args"].as_object())
        .ok_or("Commande RustSteam inconnue")?;
    let given = args.as_object().ok_or("Objet JSON attendu")?;
    if given.keys().any(|k| {
        k.ends_with('?') || !(fields.contains_key(k) || fields.contains_key(&format!("{k}?")))
    }) {
        return Err("Argument inconnu".into());
    }
    for (field, kind) in fields {
        let key = field.trim_end_matches('?');
        let Some(v) = given.get(key) else {
            if field.ends_with('?') {
                continue;
            }
            return Err(format!("Argument requis : {key}"));
        };
        let ok = match kind.as_str() {
            Some("integer") => v.as_u64().is_some_and(|x| x <= u32::MAX as u64),
            Some("boolean") => v.is_boolean(),
            Some("number") => v.as_f64().is_some_and(f64::is_finite),
            Some("string") => v
                .as_str()
                .is_some_and(|s| s.len() <= 512 && !s.chars().any(char::is_control)),
            _ => false,
        };
        if !ok {
            return Err(format!("Valeur incorrecte : {key}"));
        }
    }
    for key in ["app_id", "dlc_id", "position"] {
        if args[key].as_u64() == Some(0) {
            return Err(format!("{key} doit être positif"));
        }
    }
    if matches!(action, "preferences.set" | "downloads.configure") && given.is_empty()
        || action == "game.configure" && given.len() == 1
    {
        return Err("Aucun réglage fourni".into());
    }
    if args.get("confirm").is_some() && args["confirm"] != true {
        return Err("Confirmation explicite requise".into());
    }
    if args["limit"]
        .as_u64()
        .is_some_and(|n| !(1..=100).contains(&n))
    {
        return Err("limit doit être compris entre 1 et 100".into());
    }
    Ok(())
}

fn decimal_id(v: &Value) -> Result<u64, String> {
    v.as_str()
        .filter(|s| !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "Identifiant décimal attendu en texte".into())
}

fn app_id(args: &Value) -> Result<AppId, String> {
    args["app_id"]
        .as_u64()
        .and_then(|id| AppId::try_from(id).ok())
        .filter(|&id| id > 0)
        .ok_or_else(|| "Identifiant de jeu invalide".into())
}

fn page<T: serde::Serialize>(a: &Value, items: impl Iterator<Item = T>) -> Value {
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let limit = a["limit"].as_u64().unwrap_or(40) as usize;
    let mut rows = Vec::new();
    let mut total = 0;
    for (idx, item) in items.enumerate() {
        if idx >= offset && rows.len() < limit {
            rows.push(item);
        }
        total += 1;
    }
    json!({"total":total,"offset":offset,"items":rows,"next":(offset+rows.len()<total).then_some(offset+rows.len())})
}

fn queued() -> Value {
    json!({"accepted":true,"pending":true})
}

fn phase(s: &Phase) -> &'static str {
    match s {
        Phase::LoggedOut => "logged_out",
        Phase::Connecting => "connecting",
        Phase::Qr(_) => "qr_required",
        Phase::Guard(_) => "guard_required",
        Phase::LoggedIn => "logged_in",
    }
}

fn online(s: &client::State) -> Result<(), String> {
    if s.phase != Phase::LoggedIn || !s.online() {
        return Err("Connexion Steam requise".into());
    }
    Ok(())
}

fn busy(d: &DownloadStatus) -> bool {
    !matches!(d.phase, DownloadPhase::Done | DownloadPhase::Failed)
}

fn waiting(s: &client::State) -> Vec<AppId> {
    s.download_queue
        .iter()
        .copied()
        .filter(|id| !s.downloads.get(id).is_some_and(busy))
        .collect()
}

fn transfers(s: &client::State) -> Value {
    let mut items: Vec<_> = s.downloads.values().collect();
    items.sort_by_key(|d| d.app_id);
    let list = items.iter().map(|d| json!({
        "app_id":d.app_id, "name":s.app_name(d.app_id), "phase":d.phase, "paused":d.paused,
        "error":d.error.is_some(), "downloaded":d.downloaded, "download_total":d.download_total,
        "speed":d.speed, "disk_done":d.disk_done, "disk_total":d.disk_total, "disk_speed":d.disk_speed,
        "fraction":d.fraction()
    })).collect::<Vec<_>>();
    json!({"items":list,"queue":waiting(s),"moving":s.moving.keys().collect::<Vec<_>>(),
        "backing_up":s.backing_up.keys().collect::<Vec<_>>(), "restoring":s.restoring.as_ref().map(|r|r.app_id)})
}

fn download_command(s: &client::State, action: &str, args: &Value) -> Result<Command, String> {
    let app_id = app_id(args)?;
    let mut queue = waiting(s);
    if action == "downloads.move" {
        let i = queue
            .iter()
            .position(|&id| id == app_id)
            .ok_or("Jeu absent de la file d’attente")?;
        let pos = args["position"].as_u64().ok_or("Rang manquant")? as usize;
        if !(1..=queue.len()).contains(&pos) {
            return Err("Rang hors de la file".into());
        }
        queue.remove(i);
        queue.insert(pos - 1, app_id);
        return Ok(Command::ReorderDownloads(queue));
    }
    let job = s.downloads.get(&app_id).filter(|d| busy(d));
    if action == "downloads.cancel" && args["confirm"] == true {
        if job.is_some_and(|d| d.verifying()) {
            return Ok(Command::CancelVerify { app_id });
        }
        if job.is_some_and(|d| d.phase != DownloadPhase::Finishing) || queue.contains(&app_id) {
            return Ok(Command::CancelDownload { app_id });
        }
    }
    let job = job
        .filter(|d| !matches!(d.phase, DownloadPhase::Verifying | DownloadPhase::Finishing))
        .ok_or("Transfert non modifiable")?;
    match action {
        "downloads.pause" if !job.paused => Ok(Command::PauseDownload { app_id }),
        "downloads.resume" if job.paused => Ok(Command::ResumeDownload { app_id }),
        _ => Err("État incompatible avec cette commande".into()),
    }
}

fn download_settings(
    mut settings: DownloadSettings,
    args: &Value,
) -> Result<DownloadSettings, String> {
    for k in ["schedule_from", "schedule_to", "connections", "limit_kbps"] {
        if let Some(value) = args[k].as_u64() {
            let range = match k {
                "limit_kbps" => 256..=100000,
                "connections" => 4..=48,
                _ => 0..=23,
            };
            if !range.contains(&value) {
                return Err(format!("{k} hors limites"));
            }
        }
    }
    let mut updated = serde_json::to_value(&settings).map_err(|_| "Réglages indisponibles")?;
    for (key, value) in args.as_object().ok_or("Objet attendu")? {
        if key == "region" || updated.get(key).is_none() {
            return Err("Paramètre non pris en charge".into());
        }
        updated[key] = value.clone();
    }
    settings = serde_json::from_value(updated).map_err(|_| "Réglage invalide")?;
    Ok(settings)
}

fn prefs(p: &super::Prefs, f: AppFlags) -> Value {
    json!({
        "ask_account":f.ask_account, "auto_updates":f.auto_updates, "cloud":f.cloud,
        "toast_messages":f.toast_messages, "toast_notifications":f.toast_notifications,
        "smooth_scroll":f.smooth_scroll, "cap_fps":f.cap_fps, "overlay_enabled":f.overlay_enabled,
        "fps_high_contrast":f.fps_high_contrast, "show_whats_new":f.show_whats_new,
        "steam_profile_ui":f.steam_profile_ui, "close_to_tray":f.close_to_tray,
        "system_title_bar":f.system_title_bar, "scroll_speed":f.scroll_speed,"fps_counter":f.fps_counter,
        "auto_offline":p.auto_offline, "gameplay_downloads":client::gameplay_downloads(),
        "small_mode":p.small_mode,"language":i18n::language().code(),"zoom":p.zoom,
        "bigpicture_start":p.bigpicture_start
    })
}

fn validate_preferences(a: &Value, mut f: AppFlags) -> Result<AppFlags, String> {
    if let Some(s) = a["language"].as_str()
        && !i18n::Lang::ALL.iter().any(|l| l.code() == s)
    {
        return Err("Langue non prise en charge".into());
    }
    if a["zoom"]
        .as_f64()
        .is_some_and(|v| !(0.8..=1.6).contains(&v))
    {
        return Err("Zoom hors limites".into());
    }
    if let Some(v) = a["scroll_speed"].as_f64() {
        if !(0.5..=5.).contains(&v) {
            return Err("Défilement hors limites".into());
        }
        f.scroll_speed = v as f32;
    }
    if a.get("fps_counter").is_some() {
        f.fps_counter =
            serde_json::from_value(a["fps_counter"].clone()).map_err(|_| "Position inconnue")?
    }
    macro_rules! apply_flags {($($k:ident),*)=>{$(if let Some(v) = a[stringify!($k)].as_bool() {f.$k=v;})*};}
    apply_flags!(
        ask_account,
        auto_updates,
        cloud,
        toast_messages,
        toast_notifications,
        smooth_scroll,
        cap_fps,
        overlay_enabled,
        fps_high_contrast,
        show_whats_new,
        steam_profile_ui,
        close_to_tray,
        system_title_bar
    );
    Ok(f)
}

impl SteamApp {
    fn pilot_preferences(&mut self, ctx: &egui::Context, a: &Value) -> Reply {
        let mut flags = self.flags.lock().map_err(|_| "Réglages indisponibles")?;
        let f = validate_preferences(a, *flags)?;
        *flags = f;
        drop(flags);
        self.sync_flags(ctx);
        if let Some(value) = a["auto_offline"].as_bool() {
            self.prefs.auto_offline = value;
        }
        if let Some(value) = a["small_mode"].as_bool() {
            self.prefs.small_mode = value;
        }
        if let Some(value) = a["bigpicture_start"].as_bool() {
            self.prefs.bigpicture_start = value;
            self.prefs.bigpicture_start_explicit = true;
        }
        if let Some(value) = a["gameplay_downloads"].as_bool() {
            client::set_gameplay_downloads(value);
            self.sync_client_preferences(true);
        }
        if let Some(value) = a["zoom"].as_f64() {
            self.prefs.zoom = value as f32;
        }
        if let Some(code) = a["language"].as_str() {
            self.ask_language = None;
            self.prefs.language_asked = true;
            self.apply_actions(ctx, vec![Action::SetLanguage(code.into())]);
        }
        Ok(prefs(&self.prefs, f))
    }

    fn pilot_extension<T: 'static>(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        f: impl FnOnce(&mut T, &mut extensions::Ctx) -> Reply,
    ) -> Reply {
        let mut actions = Vec::new();
        let env = Env {
            state: &self.state,
            local: &self.local,
            theme: &self.prefs.theme,
            zoom: self.prefs.zoom,
            client: &self.client,
            actions: &mut actions,
        };
        let result = self
            .registry
            .with_ext::<T, _>(id, env, f)
            .ok_or("Extension non disponible")?;
        if !actions.is_empty() {
            self.apply_actions(ctx, actions);
        }
        result
    }

    pub(super) fn pilot_command(&mut self, ctx: &egui::Context, action: &str, a: &Value) -> Reply {
        spec(action, a)?;
        if self.exiting || self.demo {
            return Err("Session indisponible".into());
        }
        let s = &self.state;
        let signed = s.phase == Phase::LoggedIn && s.steam_id != 0;
        // Never apply a command to the outgoing profile after a switch.
        let switching = crate::accounts::pilot_switching(self);
        if switching
            && !matches!(
                action,
                "state" | "accounts.list" | "downloads.list" | "preferences.get"
            )
        {
            return Err("Connexion ou changement de compte en cours".into());
        }
        match action {
            "state" => Ok(json!({
                "switching":switching,
                "phase":phase(&s.phase),"online":signed && s.online(), "steam_id":signed.then(||s.steam_id.to_string()),
                "profile":signed.then_some(&s.persona_name),"page":signed.then_some(&self.prefs.page),
                "hidden":self.hidden,"tray":self.tray.available(),"playing":s.playing,"launching":s.launching,
                "pending_notice":self.anti_cheat_notices.front().map(|notice| notice.app_id),
                "active_downloads":s.downloads.values().filter(|d|busy(d)&&!d.paused).count(),
                "queue":waiting(s), "has_transfers":self.downloading(), "busy":crate::accounts::pilot_busy(self),
                "library_count":s.apps.as_ref().map(|apps|apps.len()),"unread_notifications":s.notifications.as_ref().map(|v|v.unread),
                "unread_messages":s.unread.values().sum::<usize>(),"error":s.last_error.is_some()||s.guard_error.is_some()
            })),
            "app.quit" => {
                if self.downloading()
                    || crate::accounts::pilot_busy(self)
                    || !self.anti_cheat_notices.is_empty()
                    || !matches!(s.phase, Phase::LoggedOut | Phase::LoggedIn)
                {
                    return Err("Opération en cours, fermeture refusée".into());
                }
                self.request_exit(ctx);
                Ok(queued())
            }
            "accounts.list" => Ok(crate::accounts::pilot_accounts(self)),
            _ if action.starts_with("accounts.") => {
                crate::accounts::pilot_change(self, action, decimal_id(&a["steam_id"])?, a)?;
                if matches!(action, "accounts.pin" | "accounts.alias") {
                    Ok(crate::accounts::pilot_accounts(self))
                } else {
                    Ok(queued())
                }
            }
            "preferences.get" => Ok(prefs(
                &self.prefs,
                *self.flags.lock().map_err(|_| "Réglages indisponibles")?,
            )),
            "preferences.set" => self.pilot_preferences(ctx, a),
            "themes.list" => {
                let t = self.themes.lock().map_err(|_| "Thèmes indisponibles")?;
                let list = t
                    .manager
                    .installed
                    .iter()
                    .map(|item| json!({"id":item.manifest.meta.id,"name":item.manifest.meta.name}))
                    .collect::<Vec<_>>();
                Ok(
                    json!({"active":self.prefs.active_theme_id.as_deref().unwrap_or("default"),"items":list}),
                )
            }
            "themes.select" => {
                let id = a["id"].as_str().ok_or("Thème manquant")?;
                let requested = (id != "default").then(|| id.to_owned());
                if requested.is_some()
                    && !self
                        .themes
                        .lock()
                        .map_err(|_| "Thèmes indisponibles")?
                        .manager
                        .installed
                        .iter()
                        .any(|t| t.manifest.meta.id == id)
                {
                    return Err("Thème non installé".into());
                }
                self.apply_actions(ctx, vec![Action::ActivateTheme(requested.clone())]);
                if self.prefs.active_theme_id != requested {
                    return Err("Activation du thème refusée".into());
                }
                Ok(json!({"active":id}))
            }
            "downloads.list" => Ok(transfers(s)),
            _ if !signed => Err("Sélectionner un profil mémorisé avec accounts.switch".into()),
            "cloud.check" if !self.prefs.cloud => Err("Steam Cloud est désactivé".into()),
            "pages.list" => Ok(
                json!({"page":self.prefs.page,"items":self.registry.pages().iter().map(|p|json!({"page":p.id,"title":p.title})).collect::<Vec<_>>()}),
            ),
            "pages.open" => {
                let p = a["page"].as_str().ok_or("Page manquante")?;
                if !self.registry.pages().iter().any(|v| v.id == p) {
                    return Err("Page non disponible".into());
                }
                if a.get("app_id").is_some() && !matches!(p, "library" | "store") {
                    return Err("Page sans fiche de jeu".into());
                }
                let arg = a["app_id"].as_u64().map(|v| v.to_string());
                self.apply_actions(
                    ctx,
                    vec![Action::Navigate {
                        page: p.into(),
                        arg,
                    }],
                );
                Ok(json!({"page":self.prefs.page,"bigpicture":self.bigpicture.active}))
            }
            "pages.back" | "pages.forward" => {
                if action == "pages.back" {
                    self.go_back()
                } else {
                    self.go_forward()
                }
                Ok(json!({"page":self.prefs.page}))
            }
            "downloads.settings" | "downloads.configure" => {
                self.pilot_extension::<Downloads>(ctx, "downloads", |dl, cx| {
                    if action == "downloads.configure" {
                        let opts = download_settings(dl.tv_settings(), a)?;
                        dl.tv_apply(cx, opts);
                    }
                    let mut out = serde_json::to_value(dl.tv_settings())
                        .map_err(|_| "Réglages indisponibles")?;
                    // Region can include a server hostname. Do not return it.
                    if let Some(o) = out.as_object_mut() {
                        o.remove("region");
                    }
                    Ok(out)
                })
            }
            _ if action.starts_with("downloads.") => {
                let cmd = download_command(s, action, a)?;
                self.client.send(cmd);
                Ok(queued())
            }
            "library.recent" => Ok(
                json!({"items":crate::recent::games(self).into_iter().map(|g|json!({"app_id":g.id,"name":g.name})).collect::<Vec<_>>()}),
            ),
            "library.refresh" => {
                self.reload_local_async(ctx);
                Ok(queued())
            }
            _ if action.starts_with("library.")
                || action.starts_with("game.")
                || action.starts_with("achievements.")
                || action.starts_with("cloud.") =>
            {
                self.pilot_extension::<Library>(ctx, "library", |lib, cx| {
                    library(lib, cx, action, a)
                })
            }
            _ if action.starts_with("store.") => {
                online(s)?;
                self.pilot_extension::<Store>(ctx, "store", |store, cx| {
                    store_query(store, cx, action, a)
                })
            }
            _ => self.pilot_community(action, a),
        }
    }

    fn pilot_community(&mut self, action: &str, a: &Value) -> Reply {
        let s = &self.state;
        let command = match action {
            "friends.list" => {
                let mut ids = s
                    .friends
                    .iter()
                    .filter_map(|(&id, rel)| (*rel == model::Relationship::Friend).then_some(id))
                    .collect::<Vec<_>>();
                ids.sort_unstable();
                return Ok(page(a,ids.into_iter().map(|id|s.persona(id)).filter(|p|a["online"].as_bool().is_none_or(|v|v==(p.state!=model::PersonaState::Offline))).map(|p|{
                    json!({"steam_id":p.steam_id.to_string(),"name":p.display_name(),"presence":p.state,"game":p.game_app_id,
                        "unread":s.unread.get(&p.steam_id).copied().unwrap_or_default(),"favorite":self.prefs.favorite_friends.contains(&p.steam_id)})
                })));
            }
            "friends.favorite" => {
                let id = decimal_id(&a["steam_id"])?;
                if s.friends.get(&id) != Some(&model::Relationship::Friend) {
                    return Err("Ami inconnu".into());
                }
                let favorites = &mut self.prefs.favorite_friends;
                favorites.retain(|v| *v != id);
                if a["enabled"] == true {
                    favorites.push(id);
                }
                return Ok(json!({"favorite":favorites.contains(&id)}));
            }
            "wishlist.list" => {
                let list = s
                    .wishlist
                    .as_ref()
                    .ok_or("Exécuter wishlist.refresh puis attendre Steam")?;
                return Ok(page(a,list.iter().enumerate().map(|(index,(id,when))|json!({"position":index+1,"app_id":id,"added":when,"name":s.app_name(*id)}))));
            }
            "notifications.list" => {
                let n = s
                    .notifications
                    .as_ref()
                    .ok_or("Exécuter notifications.refresh puis attendre Steam")?;
                return Ok(page(a,n.items.iter().map(|v|json!({"id":v.id.to_string(),"kind":v.kind,"time":v.time,"read":v.read,"app_id":v.app_id}))));
            }
            "friends.presence" => {
                use model::PersonaState::*;
                let presence = match a["status"].as_str() {
                    Some("online") => Online,
                    Some("offline") => Offline,
                    Some("away") => Away,
                    Some("busy") => Busy,
                    Some("snooze") => Snooze,
                    Some("invisible") => Invisible,
                    _ => return Err("Présence non reconnue".into()),
                };
                Command::SetPersonaState(presence)
            }
            "wishlist.refresh" => Command::LoadWishlist,
            "wishlist.set" => {
                let app_id = app_id(a)?;
                if a["enabled"] == true {
                    Command::WishlistAdd { app_id }
                } else {
                    Command::WishlistRemove { app_id }
                }
            }
            "wishlist.move" => {
                let app_id = app_id(a)?;
                let list = s.wishlist.as_ref().ok_or("Exécuter wishlist.refresh")?;
                let pos = a["position"].as_u64().ok_or("Rang manquant")? as usize;
                if !(1..=list.len()).contains(&pos) || !list.iter().any(|(id, _)| *id == app_id) {
                    return Err("Entrée ou rang invalide".into());
                }
                Command::WishlistMove {
                    app_id,
                    to: pos - 1,
                }
            }
            "notifications.refresh" => Command::LoadNotifications,
            "notifications.read" => {
                let id = decimal_id(&a["id"])?;
                if !s
                    .notifications
                    .as_ref()
                    .is_some_and(|n| n.items.iter().any(|row| row.id == id))
                {
                    return Err("Notification inconnue".into());
                }
                Command::MarkNotificationsRead { ids: vec![id] }
            }
            _ => return Err("Commande non reconnue".into()),
        };
        online(s)?;
        self.client.send(command);
        Ok(queued())
    }
}

fn store_query(store: &mut Store, cx: &mut extensions::Ctx, action: &str, a: &Value) -> Reply {
    if action == "store.search" {
        let q = a["query"].as_str().ok_or("Recherche manquante")?.trim();
        if q.is_empty() {
            return Err("Recherche vide".into());
        }
        let Some(rows) = store.pilot_search(cx, q) else {
            return Ok(json!({"pending":true}));
        };
        let items=rows?.into_iter().map(|row|json!({"app_id":row.app_id,"name":row.name,"price":row.price.label(),"windows":row.windows})).collect::<Vec<_>>();
        return Ok(json!({"pending":false,"items":items}));
    }
    if action != "store.details" {
        return Err("Commande de boutique inconnue".into());
    }
    let id = app_id(a)?;
    match store.big_picture_access(cx, id) {
        Some(Ok(false)) => return Err("Fiche masquée par les préférences".into()),
        Some(Err(_)) => return Err("Fiche indisponible".into()),
        None => return Ok(json!({"pending":true})),
        _ => {}
    }
    let Some(d) = store.details_for(cx, id) else {
        return Ok(json!({"pending":true}));
    };
    Ok(
        json!({"app_id":d.app_id,"name":d.name,"description":d.short_description,"price":d.price.as_ref().map(|p|p.label()).or(d.price_text.clone()),
        "release_date":d.release_date,"free":d.is_free,"genres":d.genres,"developers":d.developers,"publishers":d.publishers,"pending":false}),
    )
}

fn library_list(lib: &Library, cx: &extensions::Ctx, a: &Value) -> Reply {
    if cx.state.apps.is_none() {
        return Err("Bibliothèque en cours de chargement".into());
    }
    let q = a["query"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let hidden = lib.hidden_set();
    let entries = crate::builtin::entries(cx.state, cx.local);
    let list = entries.iter().filter(|e| {
        e.owned.is_some()
            && a["favorite"]
                .as_bool()
                .is_none_or(|v| v == lib.is_favorite(e.app_id))
            && a["hidden"]
                .as_bool()
                .is_none_or(|v| v == hidden.contains(&e.app_id))
            && a["installed"]
                .as_bool()
                .is_none_or(|v| v == e.installed.is_some())
            && (q.is_empty() || e.name.to_lowercase().contains(&q) || e.app_id.to_string() == q)
    });
    let count = list.clone().count();
    let offset = a["offset"].as_u64().unwrap_or(0) as usize;
    let limit = a["limit"].as_u64().unwrap_or(40) as usize;
    let rows=list.skip(offset).take(limit).map(|e|json!({
        "app_id":e.app_id,"name":e.name,"kind":e.owned.map(|o|o.kind.as_str()),"installed":e.installed.is_some(),
        "state":e.installed.map(|g|g.state),"last_played":e.installed.and_then(|g|g.last_played),
        "playtime_minutes":e.installed.and_then(|g|g.playtime_minutes),
        "favorite":lib.is_favorite(e.app_id),"hidden":hidden.contains(&e.app_id)
    })).collect::<Vec<_>>();
    Ok(
        json!({"total":count,"offset":offset,"items":rows,"next":(offset+rows.len()<count).then_some(offset+rows.len())}),
    )
}

fn library(lib: &mut Library, cx: &mut extensions::Ctx, action: &str, a: &Value) -> Reply {
    let s = cx.state;
    match action {
        "library.list" => return library_list(lib, cx, a),
        "library.collections" => {
            return Ok(page(
                a,
                lib.collections_summary()
                    .into_iter()
                    .map(|(name, ids)| json!({"name":name,"app_ids":ids})),
            ));
        }
        "library.updates" => {
            return Ok(
                json!({"items":lib.games_needing_update(cx).into_iter().map(|(id,name,size,_)|json!({"app_id":id,"name":name,"size_on_disk":size})).collect::<Vec<_>>()}),
            );
        }
        "library.storage" => {
            return Ok(
                json!({"items":cx.local.libraries.iter().enumerate().map(|(i,p)|json!({
            "library":i,"drive":p.components().next().and_then(|c|c.as_os_str().to_str()).filter(|s|s.len()==2&&s.ends_with(':')),
            "installed_count":cx.local.games.iter().filter(|g|g.library==*p).count(),
            "available_bytes":fs4::available_space(p).ok()
        })).collect::<Vec<_>>()}),
            );
        }
        _ => {}
    }
    let id = app_id(a)?;
    let apps = s
        .apps
        .as_ref()
        .ok_or("Bibliothèque en cours de chargement")?;
    let owned = apps
        .get(&id)
        .filter(|o| !o.is_dlc())
        .ok_or("Jeu absent de la bibliothèque de ce profil")?;
    let local = cx.local.games.iter().find(|g| g.app_id == id);
    let snapshot = lib.game_manage_snapshot(id);
    match action {
        "game.info" => {
            let dlc = apps
                .values()
                .filter(|o| o.is_dlc() && o.parent == Some(id))
                .map(|d| json!({"app_id":d.app_id,"name":d.name}))
                .collect::<Vec<_>>();
            let branches = owned
                .branches
                .iter()
                .filter(|b| !b.password)
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>();
            Ok(
                json!({"app_id":id,"name":owned.name,"kind":owned.kind,"installed":local.is_some(),
                    "state":local.map(|g|g.state),"size_on_disk":local.map(|g|g.size_on_disk),"last_played":local.and_then(|g|g.last_played),
                    "playtime_minutes":local.and_then(|g|g.playtime_minutes),"favorite":snapshot.favorite,"hidden":snapshot.hidden,
                    "cloud":!snapshot.cloud_off,"overlay":snapshot.overlay_on,"official_steam":lib.official_preference(id),
                    "auto_update":snapshot.auto_update,"background":snapshot.background,"branch":snapshot.branch,
                    "branches":branches,"dlc":dlc,"disabled_dlc":snapshot.disabled_dlc,"enabled_dlc":snapshot.enabled_dlc,
                    "uninstalling":snapshot.uninstalling,"verify_report":snapshot.verify_report,
                    "launch_dialog":lib.launch_dialog_pending(),"primary_action":format!("{:?}",lib.main_action(cx,id)),
                    "achievements":s.achievements.get(&id)
                }),
            )
        }
        "game.favorite" | "game.hidden" => {
            let on = a["enabled"] == true;
            if action == "game.favorite" {
                if on != snapshot.favorite {
                    lib.toggle_favorite(cx, id);
                }
            } else if on != snapshot.hidden {
                lib.toggle_hidden(cx, id);
            }
            Ok(json!({"app_id":id,"enabled":on}))
        }
        "game.configure" => {
            if lib.is_app_busy(cx, id) || s.launching == Some(id) {
                return Err("Jeu occupé".into());
            }
            for key in ["auto_update", "background"] {
                if a[key].as_u64().is_some_and(|v| v > 2) {
                    return Err(format!("Mode {key} invalide"));
                }
            }
            if let Some(b) = a["branch"].as_str() {
                if b != "public" && !owned.branches.iter().any(|v| v.name == b && !v.password) {
                    return Err("Branche privée ou inconnue".into());
                }
                lib.set_game_branch(id, b.to_string());
            }
            if let Some(v) = a["auto_update"].as_u64() {
                lib.set_game_auto_update(id, v as u8);
            }
            if let Some(v) = a["background"].as_u64() {
                lib.set_game_background_downloads(id, v as u8);
            }
            if let Some(v) = a["cloud"].as_bool() {
                lib.set_game_cloud(cx, id, v);
            }
            if let Some(v) = a["overlay"].as_bool() {
                lib.set_game_overlay(id, v);
            }
            if let Some(v) = a["official_steam"].as_bool() {
                lib.set_official_preference(id, v);
            }
            Ok(json!({"app_id":id,"applied":true}))
        }
        "game.dlc" => {
            let dlc = a["dlc_id"].as_u64().ok_or("DLC manquant")? as u32;
            if !apps
                .get(&dlc)
                .is_some_and(|o| o.is_dlc() && o.parent == Some(id))
            {
                return Err("DLC absent du profil ou incompatible".into());
            }
            lib.toggle_game_dlc(id, dlc, a["enabled"] == true);
            Ok(json!({"app_id":id,"dlc_id":dlc,"enabled":a["enabled"]}))
        }
        "game.play" => {
            if s.playing.is_some()
                || s.launching.is_some()
                || lib.launch_dialog_pending()
                || lib.main_action(cx, id) != MainAction::Play
                || !local.is_some_and(|g| {
                    g.state == model::InstallState::Installed && g.install_dir.is_dir()
                })
                || !owned
                    .launch
                    .iter()
                    .any(|l| l.runs_on_this_os() && !l.executable.trim().is_empty())
                || !crate::builtin::library::is_game_kind(&owned.kind)
            {
                return Err("Lancement indisponible, vérifier game.info et state".into());
            }
            lib.run_main_action(cx, id);
            Ok(json!({"accepted":true,"pending":true,"launch_dialog":lib.launch_dialog_pending()}))
        }
        "game.stop" if s.playing == Some(id) && a["confirm"] == true => {
            cx.send(Command::StopGame { app_id: id });
            Ok(queued())
        }
        "game.install" => {
            online(s)?;
            if lib.main_action(cx, id) != MainAction::Install || s.restoring.is_some() {
                return Err("Installation indisponible".into());
            }
            if let Some(index) = a["library"].as_u64()
                && index as usize >= cx.local.libraries.len()
            {
                return Err("Bibliothèque d’installation inconnue".into());
            }
            let plan = lib.install_plan(cx, id, "windows");
            let destination = if let Some(index) = a["library"].as_u64() {
                cx.local.libraries[index as usize].clone()
            } else {
                plan.default
            };
            let free = plan
                .libraries
                .iter()
                .find(|(path, _)| *path == destination)
                .map(|(_, n)| *n)
                .ok_or("Espace indisponible")?;
            if !destination.is_absolute() || !destination.is_dir() || free == 0 || free < plan.size
            {
                return Err("Espace insuffisant ou bibliothèque inaccessible".into());
            }
            lib.install_to(cx, id, destination, false, "windows");
            Ok(queued())
        }
        "game.update" => {
            online(s)?;
            if lib.main_action(cx, id) != MainAction::Update || lib.is_app_busy(cx, id) {
                return Err("Pas de mise à jour disponible ou jeu occupé".into());
            }
            lib.run_main_action(cx, id);
            Ok(queued())
        }
        "game.verify" | "cloud.check" => {
            online(s)?;
            let game = local.cloned().ok_or("Jeu non installé")?;
            if lib.is_app_busy(cx, id) || s.launching == Some(id) || s.restoring.is_some() {
                return Err("Jeu ou fichiers occupés".into());
            }
            if action == "game.verify" {
                lib.verify_game_quiet(cx, &game)
            } else {
                if snapshot.cloud_off || owned.cloud.is_none() {
                    return Err("Steam Cloud indisponible pour ce jeu".into());
                }
                cx.send(Command::CloudSync {
                    app_id: id,
                    install_dir: game.install_dir,
                    mode: client::cloud::Mode::Check,
                    keep_local: vec![],
                    keep_cloud: vec![],
                    then_launch: None,
                });
            }
            Ok(queued())
        }
        "cloud.status" => Ok(
            json!({"pending":s.cloud_syncing.contains(&id),"upload_pending":s.cloud_pending.contains(&id),
            "report":s.cloud.get(&id).map(|r|json!({"downloaded":r.downloaded,"uploaded":r.uploaded,"up_to_date":r.up_to_date,
                "conflicts":r.conflicts.len(),"errors":r.errors.len(),"finished":r.finished,"files":r.cloud_files,"bytes":r.cloud_bytes,"quota_bytes":r.quota_bytes}))}),
        ),
        "achievements.refresh" => {
            online(s)?;
            cx.send(Command::LoadAchievements {
                app_id: id,
                language: i18n::language().steam_name().into(),
            });
            Ok(queued())
        }
        "achievements.list" => {
            let items = s
                .achievement_list
                .get(&id)
                .ok_or("Exécuter achievements.refresh puis attendre Steam")?
                .as_ref()
                .map_err(|_| "Succès indisponibles")?;
            Ok(page(a,items.iter().map(|row|json!({"name":row.name,"unlocked":row.unlocked,"unlock_time":row.unlock_time,"percent":row.global_percent}))))
        }
        _ => Err("Commande indisponible dans cet état".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::State;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn local_transport_serves_a_real_download_snapshot_without_steam() {
        use std::{
            fs::OpenOptions,
            io::{Read, Write},
            time::{Duration, Instant},
        };
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
        }
        let mut session = 0;
        let pid = std::process::id();
        // SAFETY: local process, writable u32 and no retained pointers.
        assert_ne!(unsafe { ProcessIdToSessionId(pid, &mut session) }, 0);
        let key: &'static str = Box::leak(format!("aurora-unittest-{pid}").into_boxed_str());
        let path = format!(r"\\.\pipe\RustPilot.v1.{session}.{key}");
        let (wake, ready) = std::sync::mpsc::channel();
        let server = crate::rustpilot::start(key, move || {
            let _ = wake.send(());
        });
        let worker = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut pipe = loop {
                if let Ok(pipe) = OpenOptions::new().read(true).write(true).open(&path) {
                    break pipe;
                }
                assert!(Instant::now() < deadline, "tube d’essai indisponible");
                std::thread::sleep(Duration::from_millis(10));
            };
            let request = br#"{"action":"downloads.list","args":{}}"#;
            pipe.write_all(&(request.len() as u32).to_le_bytes())
                .unwrap();
            pipe.write_all(request).unwrap();
            let mut size = [0; 4];
            pipe.read_exact(&mut size).unwrap();
            let n = u32::from_le_bytes(size);
            assert!(n < 4096);
            let mut result = vec![0; n as usize];
            pipe.read_exact(&mut result).unwrap();
            pipe.write_all(&[1]).unwrap();
            serde_json::from_slice::<Value>(&result).unwrap()
        });
        ready.recv_timeout(Duration::from_secs(8)).expect("réveil");
        let fixture = State {
            download_queue: vec![31, 32],
            ..Default::default()
        };
        server.poll(|action, args| {
            spec(action, args)?;
            assert_eq!(action, "downloads.list");
            Ok(transfers(&fixture))
        });
        let result = worker.join().unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["queue"], json!([31, 32]));
    }

    #[test]
    fn catalog_has_no_hidden_arguments_or_unsafe_calls() {
        let specs: Vec<Value> =
            serde_json::from_str(include_str!("../../../../rustpilot.json")).unwrap();
        let mut keys = BTreeSet::new();
        for entry in specs {
            let action = entry["name"].as_str().unwrap();
            assert!(keys.insert(action.to_string()));
            assert!(entry["write"].is_boolean());
            let mut args = json!({});
            for (name, kind) in entry["args"].as_object().unwrap() {
                args[name.trim_end_matches('?')] = match kind.as_str().unwrap() {
                    "string" => json!("1"),
                    "integer" => json!(1),
                    "boolean" => json!(true),
                    "number" => json!(1.0),
                    _ => panic!("invalid type"),
                };
            }
            spec(action, &args).unwrap();
            args["path"] = json!("C:\\disallowed");
            assert!(spec(action, &args).is_err());
        }
        assert!(keys.len() >= 55);
        for action in [
            "command",
            "accounts.password",
            "shell",
            "messaging.send",
            "game.launch_with_args",
        ] {
            assert!(spec(action, &json!({})).is_err());
        }
        for args in [
            json!({"app_id":0}),
            json!({"app_id":-2}),
            json!({"app_id":4294967296u64}),
            json!({"app_id":4.3}),
            json!({"app_id":3,"args":"-bad"}),
        ] {
            assert!(spec("game.play", &args).is_err());
        }
        assert!(spec("game.stop", &json!({"app_id":5})).is_err());
        assert!(spec("downloads.cancel", &json!({"app_id":5,"confirm":false})).is_err());
        assert!(spec("preferences.set", &json!({"zoom?":1.0})).is_err());
        assert!(spec("library.list", &json!({"limit":101})).is_err());
    }

    #[test]
    fn profiles_and_challenges_keep_private_fields_private() {
        assert_eq!(phase(&Phase::Qr("DO_NOT_RETURN".into())), "qr_required");
        assert_eq!(phase(&Phase::Guard(vec![])), "guard_required");
        assert_eq!(
            decimal_id(&json!("76561198012345678")).unwrap(),
            76561198012345678
        );
        for invalid in [
            json!(123),
            json!(""),
            json!("-123"),
            json!("01"),
            json!("+11"),
            json!("18446744073709551616"),
        ] {
            assert!(decimal_id(&invalid).is_err());
        }
        let p = super::super::Prefs {
            auto_login: Some("DO_NOT_RETURN".into()),
            ..Default::default()
        };
        assert!(
            !prefs(&p, AppFlags::default())
                .to_string()
                .contains("DO_NOT_RETURN")
        );
    }

    #[test]
    fn transfer_status_does_not_export_paths_or_raw_errors() {
        let mut s = State::default();
        s.downloads.insert(
            10,
            DownloadStatus {
                app_id: 10,
                phase: DownloadPhase::Downloading,
                downloaded: 33,
                download_total: 100,
                error: Some("DO_NOT_RETURN".into()),
                install_dir: Some("DO_NOT_RETURN".into()),
                notes: vec!["DO_NOT_RETURN".into()],
                ..Default::default()
            },
        );
        s.download_queue = vec![10, 20, 30, 40];
        let response = transfers(&s);
        assert_eq!(response["queue"], json!([20, 30, 40]));
        assert!(!response.to_string().contains("DO_NOT_RETURN"));
        assert_eq!(response["items"][0]["downloaded"], 33);
        let move_request = json!({"app_id":40,"position":1});
        assert!(
            matches!(download_command(&s,"downloads.move",&move_request),Ok(Command::ReorderDownloads(order)) if order==[40,20,30])
        );
        assert!(
            download_command(&s, "downloads.move", &json!({"app_id":10,"position":1})).is_err()
        );
        assert!(
            download_command(&s, "downloads.move", &json!({"app_id":20,"position":4})).is_err()
        );
        assert!(matches!(
            download_command(&s, "downloads.cancel", &json!({"app_id":40,"confirm":true})),
            Ok(Command::CancelDownload { app_id: 40 })
        ));
    }

    #[test]
    fn pause_resume_and_verify_cancel_are_distinct() {
        let mut s = State::default();
        let args = json!({"app_id":10});
        let cancel = json!({"app_id":10,"confirm":true});
        s.downloads.insert(
            10,
            DownloadStatus {
                app_id: 10,
                phase: DownloadPhase::Downloading,
                ..Default::default()
            },
        );
        assert!(matches!(
            download_command(&s, "downloads.pause", &args),
            Ok(Command::PauseDownload { app_id: 10 })
        ));
        assert!(download_command(&s, "downloads.resume", &args).is_err());
        s.downloads.get_mut(&10).unwrap().paused = true;
        assert!(matches!(
            download_command(&s, "downloads.resume", &args),
            Ok(Command::ResumeDownload { app_id: 10 })
        ));
        s.downloads.get_mut(&10).unwrap().phase = DownloadPhase::Verifying;
        assert!(download_command(&s, "downloads.resume", &args).is_err());
        assert!(matches!(
            download_command(&s, "downloads.cancel", &cancel),
            Ok(Command::CancelVerify { app_id: 10 })
        ));
        s.downloads.get_mut(&10).unwrap().phase = DownloadPhase::Finishing;
        assert!(download_command(&s, "downloads.cancel", &cancel).is_err());
    }

    #[test]
    fn preferences_validate_partial_updates() {
        let f = AppFlags {
            close_to_tray: true,
            ..Default::default()
        };
        let edited =
            validate_preferences(&json!({"toast_notifications":true,"zoom":1.2}), f).unwrap();
        assert!(edited.close_to_tray && edited.toast_notifications);
        for bad in [
            json!({"scroll_speed":7}),
            json!({"language":"french"}),
            json!({"zoom":0.1}),
            json!({"fps_counter":"wrong"}),
        ] {
            assert!(validate_preferences(&bad, f).is_err());
        }
        let edited = download_settings(
            Default::default(),
            &json!({"connections":6,"schedule_to":22}),
        )
        .unwrap();
        assert_eq!(edited.connections, 6);
        assert_eq!(edited.schedule_to, 22);
        assert_eq!(edited.limit_kbps, 10000);
        for bad in [
            json!({"connections":2}),
            json!({"schedule_from":24}),
            json!({"limit_kbps":10000000}),
            json!({"region":"unsafe"}),
        ] {
            assert!(download_settings(Default::default(), &bad).is_err());
        }
    }

    #[test]
    fn library_queries_respect_current_profile_and_send_only_typed_commands() {
        let mut s = State {
            phase: Phase::LoggedIn,
            steam_id: 77,
            ..Default::default()
        };
        let game = |app_id, name: &str| model::OwnedApp {
            app_id,
            name: name.into(),
            kind: "game".into(),
            ..Default::default()
        };
        s.apps = Some(BTreeMap::from([
            (1, game(1, "Jeu 1")),
            (2, game(2, "Jeu 2")),
        ]));
        let local = local::LocalState {
            games: vec![model::InstalledGame {
                app_id: 3,
                name: "Jeu autre profil".into(),
                install_dir: "DO_NOT_RETURN".into(),
                library: "DO_NOT_RETURN".into(),
                size_on_disk: 0,
                last_updated: None,
                last_update_bytes: None,
                last_played: None,
                playtime_minutes: None,
                state: model::InstallState::Installed,
            }],
            ..Default::default()
        };
        let theme = ui::Theme::default();
        let mut registry = extensions::Registry::default();
        let mut actions = vec![];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let client = client::Client::from_sender(tx);
        let mut cx =
            extensions::Ctx::new(&s, &local, &theme, 1., &client, &mut registry, &mut actions);
        let mut lib = Library::default();
        let result = library(
            &mut lib,
            &mut cx,
            "library.list",
            &json!({"query":"JEU","limit":1}),
        )
        .unwrap();
        assert_eq!(result["total"], 2);
        assert_eq!(result["next"], 1);
        assert_eq!(result["items"][0]["app_id"], 1);
        assert!(library(&mut lib, &mut cx, "game.info", &json!({"app_id":3})).is_err());
        assert!(library(&mut lib, &mut cx, "game.play", &json!({"app_id":3})).is_err());
        assert!(
            library(
                &mut lib,
                &mut cx,
                "game.install",
                &json!({"app_id":1,"library":123})
            )
            .is_err()
        );
        assert!(rx.try_recv().is_err());
        assert!(
            library(
                &mut lib,
                &mut cx,
                "achievements.refresh",
                &json!({"app_id":2})
            )
            .is_ok()
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::LoadAchievements { app_id: 2, .. })
        ));
    }
}
