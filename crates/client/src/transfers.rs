//! One account owns one worker. Only its JoinHandle can finish the active
//! transfer. Metadata failures and stale UI events cannot detach a writer.
use crate::{Event, Sink, download::InstallRequest, store};
use model::{AppId, OwnedApp, SteamId};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering};
use std::time::Instant;

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedRequest {
    #[serde(flatten)]
    request: InstallRequest,
    #[serde(default)]
    paused: bool,
}

pub(crate) struct Active {
    pub request: InstallRequest,
    pub progress: Arc<depot::Progress>,
    task: tokio::task::JoinHandle<Result<depot::Report, String>>,
    dest: PathBuf,
    samples: VecDeque<(Instant, u64, u64)>,
    // Scoped to this worker only. Never persist as a manual pause.
    paused_by_game: bool,
}

impl Active {
    pub fn new(request: InstallRequest, progress: Arc<depot::Progress>, dest: PathBuf,
               task: tokio::task::JoinHandle<Result<depot::Report, String>>) -> Self {
        Self { request, progress, task, dest, samples: Default::default(), paused_by_game: false }
    }

    pub fn report(&mut self, sink: &Sink) {
        let p = &self.progress;
        if p.cancel.load(Ordering::Acquire) { return; }
        let mut status = crate::download::status(self.request.app_id, p, 0);
        status.install_dir = Some(self.dest.clone());
        if status.paused {
            self.samples.clear();
        } else {
            let now = Instant::now();
            let disk = p.written.load(Ordering::Relaxed);
            self.samples.push_back((now, status.downloaded, disk));
            if self.samples.len() > 10 { self.samples.pop_front(); }
            if let Some((then, net_before, disk_before)) = self.samples.front() {
                let elapsed = now.duration_since(*then).as_secs_f64();
                if elapsed > 0.0 {
                    status.speed = (status.downloaded.saturating_sub(*net_before) as f64 / elapsed) as u64;
                    status.disk_speed = (disk.saturating_sub(*disk_before) as f64 / elapsed) as u64;
                }
            }
        }
        sink(Event::Download(status));
    }
}

// Dropping the runtime can cancel the session between select! branches.
// Also wake a paused blocking planner in that case.
impl Drop for Active {
    fn drop(&mut self) {
        if !self.progress.ended.load(Ordering::Acquire) {
            self.progress.suspend.store(true, Ordering::Release);
        }
    }
}

fn read_list(path: &Path) -> Vec<SavedRequest> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

// Only conflict when both accounts would write the same game in the
// same library. Other libraries and unrelated games remain independent.
pub(crate) fn held_elsewhere(owner: SteamId, req: &InstallRequest) -> bool {
    let own = format!("downloads-{owner}.json");
    let Ok(files) = std::fs::read_dir(store::config_dir()) else { return false };
    files.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { return false };
        if name == own || name.strip_prefix("downloads-").and_then(|s| s.strip_suffix(".json")?.parse::<SteamId>().ok()).is_none()
            || !entry.file_type().is_ok_and(|t| t.is_file()) {
            return false;
        }
        read_list(&entry.path()).iter().any(|r| r.request.app_id == req.app_id
            && (r.request.library == req.library || matches!(
                (r.request.library.canonicalize(), req.library.canonicalize()), (Ok(a), Ok(b)) if a == b)))
    })
}

/// Exclude already scheduled installs from automatic updates, even when
/// several accounts share a library. Manual installs remain possible.
pub fn pending_downloads() -> HashSet<AppId> {
    let mut ids = HashSet::new();
    if let Ok(files) = std::fs::read_dir(store::config_dir()) {
        for entry in files.flatten() {
            let name = entry.file_name();
            if name.to_str().and_then(|s| s.strip_prefix("downloads-")?.strip_suffix(".json")?.parse::<SteamId>().ok()).is_some()
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                ids.extend(read_list(&entry.path()).into_iter().map(|s| s.request.app_id));
            }
        }
    }
    ids
}

pub(crate) struct Transfers {
    pub active: Option<Active>,
    pub queue: VecDeque<InstallRequest>,
    // Read before accepting commands. An install sent while the library
    // loads must not overwrite previously suspended work.
    saved: Vec<InstallRequest>,
    manual: HashSet<AppId>,
    // Also show previously scheduled games when automatic updates are
    // disabled, without actually contacting a content server.
    held: HashSet<AppId>,
    path: PathBuf,
}

impl Transfers {
    pub fn for_account(id: SteamId) -> Self {
        Self::open(store::config_dir().join(format!("downloads-{id}.json")))
    }

    fn open(path: PathBuf) -> Self {
        let mut manual = HashSet::new();
        let mut seen = HashSet::new();
        let mut saved = Vec::new();
        for row in read_list(&path) {
            if seen.insert(row.request.app_id) {
                if row.paused { manual.insert(row.request.app_id); }
                saved.push(row.request);
            }
        }
        Self { active: None, queue: VecDeque::new(), saved, manual, held: HashSet::new(), path }
    }

    pub fn restore(&mut self, apps: &HashMap<AppId, OwnedApp>) {
        // Keep unavailable requests dormant if the first library is incomplete.
        self.saved.retain(|req| {
            if !apps.contains_key(&req.app_id) { return true; }
            self.queue.push_back(req.clone());
            false
        });
    }

    pub fn restore_ready(&mut self, apps: &HashMap<AppId, OwnedApp>, auto: bool, sink: &Sink) {
        if auto {
            if let Some(active) = &mut self.active {
                let id = active.request.app_id;
                if self.held.contains(&id) && !self.manual.contains(&id) {
                    active.progress.paused.store(false, Ordering::Release);
                    active.report(sink);
                }
            }
            self.held.clear();
        } else {
            self.held.extend(self.saved.iter().filter(|r| apps.contains_key(&r.app_id)).map(|r| r.app_id));
        }
        self.restore(apps);
    }

    // A worker still fetching metadata holds the previous CM connection.
    // Re-create it on reconnect, preserving any explicit pause.
    pub async fn refresh_connection(&mut self) {
        let Some(active) = self.active.as_ref() else { return };
        if active.progress.phase() != depot::Phase::Preparing || active.progress.cancel.load(Ordering::Acquire) {
            return;
        }
        let req = active.request.clone();
        let manual = self.manual.contains(&req.app_id);
        let held = self.held.contains(&req.app_id);
        active.progress.suspend.store(true, Ordering::Release);
        let (id, result) = self.finished().await;
        if result.is_err() {
            if manual { self.manual.insert(id); }
            if held { self.held.insert(id); }
            self.queue.push_front(req);
        }
    }

    pub fn should_pause(&self, id: AppId) -> bool {
        self.manually_paused(id) || self.held.contains(&id)
    }

    pub fn active_id(&self) -> Option<AppId> {
        self.active.as_ref().map(|a| a.request.app_id)
    }

    pub fn enqueue(&mut self, req: InstallRequest) {
        let running = self.active.as_ref().is_some_and(|a| a.request.app_id == req.app_id && !a.progress.cancel.load(Ordering::Acquire));
        if !running && !self.queue.iter().any(|q| q.app_id == req.app_id) {
            self.saved.retain(|q| q.app_id != req.app_id);
            self.manual.remove(&req.app_id);
            self.held.remove(&req.app_id);
            self.queue.push_back(req);
        }
    }

    pub fn cancel(&mut self, id: AppId) {
        self.queue.retain(|r| r.app_id != id);
        self.saved.retain(|r| r.app_id != id);
        self.manual.remove(&id);
        self.held.remove(&id);
        if let Some(active) = self.active.as_ref().filter(|a| a.request.app_id == id) {
            active.progress.cancel.store(true, Ordering::Release);
        }
    }

    pub fn set_paused(&mut self, id: AppId, pause: bool, sink: &Sink) {
        let Some(active) = self.active.as_mut().filter(|a| a.request.app_id == id) else { return };
        active.paused_by_game = false;
        self.held.remove(&id);
        if pause { self.manual.insert(id); } else { self.manual.remove(&id); }
        active.progress.paused.store(pause, Ordering::Release);
        active.report(sink);
        self.save();
    }

    /// Return true only if this worker acquired or released its own pause.
    /// Manual, held and connection pauses always win over stale UI commands.
    pub fn game_pause(&mut self, id: AppId, pause: bool, online: bool, sink: &Sink) -> bool {
        if self.should_pause(id) { return false; }
        let Some(active) = self.active.as_mut().filter(|a| a.request.app_id == id) else { return false };
        if active.progress.cancel.load(Ordering::Acquire) || active.progress.suspend.load(Ordering::Acquire) {
            return false;
        }
        if pause {
            if !online || active.progress.paused.load(Ordering::Acquire) { return false; }
        } else if !active.paused_by_game {
            return false;
        }
        active.paused_by_game = pause;
        active.progress.paused.store(pause || !online, Ordering::Release);
        active.report(sink);
        true
    }

    pub fn manually_paused(&self, id: AppId) -> bool {
        self.manual.contains(&id)
    }

    pub fn next(&mut self, apps: &HashMap<AppId, OwnedApp>, sink: &Sink) -> Option<(InstallRequest, OwnedApp)> {
        if self.active.is_some() { return None; }
        while let Some(req) = self.queue.pop_front() {
            if let Some(app) = apps.get(&req.app_id) {
                return Some((req, app.clone()));
            }
            // This request never acquired a worker. It must not send a
            // completion through the next worker's channel.
            self.manual.remove(&req.app_id);
            sink(Event::DownloadFinished { app_id: req.app_id, result: Err("This game is not in this account's library.".into()) });
        }
        None
    }

    pub fn report_queue(&self, sink: &Sink) {
        sink(Event::DownloadQueue(self.queue.iter().map(|q| q.app_id).collect()));
    }

    fn persist(&self) -> io::Result<()> {
        let running = self.active.iter().filter(|a| !a.progress.cancel.load(Ordering::Acquire)).map(|a| &a.request);
        let list: Vec<_> = running.chain(self.queue.iter()).chain(self.saved.iter())
            .map(|r| SavedRequest { request: r.clone(), paused: self.manual.contains(&r.app_id) }).collect();
        if list.is_empty() {
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            };
        }
        let bytes = serde_json::to_vec_pretty(&list)?;
        store::write_private(&self.path, &bytes)
    }

    pub fn save(&self) {
        if let Err(e) = self.persist() {
            tracing::warn!("could not save download queue: {e}");
        }
    }

    // Polling a JoinHandle by reference is cancellation-safe in select!.
    // The session is the only publisher of progress and completion events.
    pub async fn finished(&mut self) -> (AppId, Result<String, String>) {
        let Some(active) = self.active.as_mut() else { return std::future::pending().await };
        let result = (&mut active.task).await.unwrap_or_else(|e| Err(e.to_string()));
        let id = active.request.app_id;
        active.progress.ended.store(true, Ordering::Release);
        self.active = None;
        self.manual.remove(&id);
        self.held.remove(&id);
        let message = result.map(|r| format!("{} MB downloaded, {} MB reused, {} files unchanged",
            r.downloaded_bytes / 1_048_576, r.reused_bytes / 1_048_576, r.skipped));
        (id, message)
    }

    /// Save before requesting suspension, then wait for all writes to drain.
    /// No new work is started during the handoff. A failed save keeps the
    /// interactive session open with the download still controllable.
    pub async fn suspend(&mut self, switching: bool) -> io::Result<()> {
        if self.active.is_some() || !self.queue.is_empty() {
            if let Err(e) = self.persist() {
                if switching { return Err(e); }
                tracing::warn!("could not save download queue on disconnect: {e}");
            }
        }
        if let Some(active) = self.active.as_ref() {
            active.progress.suspend.store(true, Ordering::Release);
            let (_, result) = self.finished().await;
            // If already committing, the install completed during logout.
            // Otherwise retain the snapshot including its manual pause flag.
            if result.is_ok() { self.save(); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn scratch() -> PathBuf {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("aurora-queue-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    fn request(app_id: AppId) -> InstallRequest {
        InstallRequest {
            app_id, library: "library".into(), steam_root: "root".into(),
            branch: "public".into(), language: "french".into(), platform: "windows".into(),
            skip_dlc: vec![], add_dlc: vec![],
        }
    }

    fn worker(req: InstallRequest) -> Active {
        let p = Arc::new(depot::Progress::default());
        let progress = p.clone();
        let job = tokio::spawn(async move {
            loop {
                progress.checkpoint().await.map_err(|e| e.to_string())?;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        Active::new(req, p, "game".into(), job)
    }

    #[tokio::test]
    async fn game_pause_never_resumes_a_manual_pause_or_replacement_worker() {
        let dir = scratch();
        let path = dir.join("queue.json");
        let mut list = Transfers::open(path.clone());
        let sink: Sink = Arc::new(|_| {});
        list.active = Some(worker(request(42)));
        let first = list.active.as_ref().unwrap().progress.clone();
        // A user command may already be queued before the game starts.
        list.set_paused(42, true, &sink);
        assert!(!list.game_pause(42, true, true, &sink));
        assert!(!list.game_pause(42, false, true, &sink));
        assert!(first.paused.load(Ordering::Acquire));
        list.set_paused(42, false, &sink);
        assert!(list.game_pause(42, true, true, &sink));
        assert!(!list.game_pause(41, false, true, &sink));
        assert!(list.game_pause(42, false, true, &sink));
        assert!(!first.paused.load(Ordering::Acquire));
        assert!(list.game_pause(42, true, true, &sink));
        // Revoke ownership even when the displayed state has not caught up.
        list.set_paused(42, true, &sink);
        assert!(!list.game_pause(42, false, true, &sink));
        assert!(first.paused.load(Ordering::Acquire));
        list.set_paused(42, false, &sink);
        assert!(list.game_pause(42, true, true, &sink));
        list.suspend(true).await.unwrap();
        assert!(!Transfers::open(path.clone()).manually_paused(42));
        list.active = Some(worker(request(42)));
        assert!(!list.game_pause(42, false, true, &sink));
        assert!(list.game_pause(42, true, true, &sink));
        assert!(list.game_pause(42, false, false, &sink));
        assert!(list.active.as_ref().unwrap().progress.paused.load(Ordering::Acquire));
        list.suspend(true).await.unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn account_switch_saves_queue_and_joins_even_when_already_paused() {
        for manual in [true, false] {
            let dir = scratch();
            let path = dir.join("downloads-1.json");
            let mut list = Transfers::open(path.clone());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let sink: Sink = Arc::new(move |e| { let _ = tx.send(e); });
            let apps = HashMap::from([(1, OwnedApp::default()), (2, OwnedApp::default())]);
            for id in [999, 1, 2] { list.enqueue(request(id)); }
            let (req, _) = list.next(&apps, &sink).unwrap();
            assert!(matches!(rx.try_recv(), Ok(Event::DownloadFinished { app_id: 999, .. })));
            assert_eq!(req.app_id, 1);
            let active = worker(req);
            let p = active.progress.clone();
            list.active = Some(active);
            assert!(list.next(&apps, &sink).is_none());
            list.set_paused(1, true, &sink);
            assert!(matches!(rx.try_recv(), Ok(Event::Download(d)) if d.paused && d.speed == 0 && d.disk_speed == 0));
            if !manual {
                list.set_paused(1, false, &sink);
                assert!(matches!(rx.try_recv(), Ok(Event::Download(d)) if !d.paused));
            }
            tokio::time::timeout(Duration::from_secs(2), list.suspend(true)).await.unwrap().unwrap();
            assert!(p.suspend.load(Ordering::Acquire));
            assert!(p.ended.load(Ordering::Acquire));
            assert!(!p.cancel.load(Ordering::Acquire));
            assert!(list.active.is_none());
            let mut other = Transfers::open(dir.join("downloads-2.json"));
            other.restore(&apps);
            assert!(other.queue.is_empty());
            let mut back = Transfers::open(path.clone());
            back.restore(&apps);
            assert_eq!(back.queue.iter().map(|r| r.app_id).collect::<Vec<_>>(), vec![1, 2]);
            assert_eq!(back.manually_paused(1), manual);
            assert_eq!(back.queue[0].language, "french");
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn account_switch_save_failure_leaves_worker_controllable() {
        let dir = scratch();
        let mut list = Transfers::open(dir.clone()); // cannot replace a directory
        list.active = Some(worker(request(1)));
        assert!(list.suspend(true).await.is_err());
        let p = &list.active.as_ref().unwrap().progress;
        assert!(!p.suspend.load(Ordering::Acquire));
        list.cancel(1);
        assert!(list.finished().await.1.is_err());
        std::fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn account_switch_finished_install_is_not_replayed() {
        let dir = scratch();
        let path = dir.join("downloads-1.json");
        let mut list = Transfers::open(path.clone());
        list.active = Some(Active::new(request(1), Default::default(), "game".into(),
            tokio::spawn(async { Ok(depot::Report::default()) })));
        list.enqueue(request(2));
        list.suspend(true).await.unwrap();
        let rows = read_list(&path);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].request.app_id, 2);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn account_switch_disabled_updates_show_resume_and_keep_manual_pause_on_reconnect() {
        let dir = scratch();
        let path = dir.join("downloads-1.json");
        std::fs::write(&path, serde_json::to_vec(&vec![request(1)]).unwrap()).unwrap();
        let mut list = Transfers::open(path.clone());
        let sink: Sink = Arc::new(|_| {});
        let apps = HashMap::from([(1, OwnedApp::default())]);
        list.restore_ready(&apps, false, &sink);
        assert!(list.should_pause(1));
        let (req, _) = list.next(&apps, &sink).unwrap();
        list.active = Some(worker(req));
        list.set_paused(1, true, &sink);
        list.refresh_connection().await;
        list.restore_ready(&apps, true, &sink);
        assert_eq!(list.queue.len(), 1);
        assert!(list.should_pause(1));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn account_switch_legacy_requests_survive_early_install_and_disabled_updates() {
        let dir = scratch();
        let path = dir.join("downloads-1.json");
        std::fs::write(&path, serde_json::to_vec(&vec![request(1), request(1)]).unwrap()).unwrap();
        let mut list = Transfers::open(path.clone());
        list.enqueue(request(2));
        list.persist().unwrap();
        assert_eq!(read_list(&path).len(), 2);
        list.restore(&HashMap::new());
        assert_eq!(list.queue.len(), 1);
        list.restore(&HashMap::from([(1, OwnedApp::default())]));
        assert_eq!(list.queue.len(), 2);
        assert!(!list.manually_paused(1));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn account_switch_pauses_real_writes_and_resumes_at_the_saved_offset() {
        use std::fs;
        use std::io::Write;
        use tokio::sync::mpsc;
        use tokio::time::{sleep, timeout};

        const BLOCK: usize = 4096;
        const DEADLINE: Duration = Duration::from_secs(3);
        const QUIET: Duration = Duration::from_millis(125);

        // A synthetic source replaces the network. The file, Progress,
        // worker lifetime and per-account queues use the real control path.
        fn writer(req: InstallRequest, data: Arc<[u8]>) -> (Active, mpsc::UnboundedReceiver<usize>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let progress = Arc::new(depot::Progress::default());
            let p = progress.clone();
            let dir = req.library.clone();
            let part = dir.join("game.sirpart");
            let job = tokio::spawn(async move {
                let mut file = fs::OpenOptions::new().create(true).append(true).open(part).unwrap();
                let mut offset = file.metadata().unwrap().len() as usize;
                p.set_phase(depot::Phase::Downloading);
                p.disk_total.store(data.len() as u64, Ordering::Release);
                p.disk_done.store(offset as u64, Ordering::Release);
                tx.send(offset).unwrap();
                for block in data[offset..].chunks(BLOCK) {
                    sleep(Duration::from_millis(8)).await;
                    p.checkpoint().await.map_err(|e| e.to_string())?;
                    file.write_all(block).unwrap();
                    file.flush().unwrap();
                    offset += block.len();
                    p.written.fetch_add(block.len() as u64, Ordering::Release);
                    p.disk_done.store(offset as u64, Ordering::Release);
                    tx.send(offset).unwrap();
                }
                file.sync_all().unwrap();
                Ok(depot::Report::default())
            });
            (Active::new(req, progress, dir, job), rx)
        }

        let dir = scratch();
        let a_path = dir.join("downloads-1.json");
        let b_path = dir.join("downloads-2.json");
        let part = dir.join("game.sirpart");
        let data: Arc<[u8]> = (0..16 * BLOCK + 37).map(|i| (i % 251) as u8).collect::<Vec<_>>().into();
        let apps = HashMap::from([(42, OwnedApp::default())]);
        let sink: Sink = Arc::new(|_| {});
        let mut a = Transfers::open(a_path.clone());
        let mut req = request(42);
        req.library = dir.clone();
        a.enqueue(req);
        let (req, _) = a.next(&apps, &sink).unwrap();
        let (active, mut updates) = writer(req, data.clone());
        let p = active.progress.clone();
        a.active = Some(active);
        assert_eq!(timeout(DEADLINE, updates.recv()).await.unwrap(), Some(0));
        for expected in [BLOCK, 2 * BLOCK] {
            assert_eq!(timeout(DEADLINE, updates.recv()).await.unwrap(), Some(expected));
            assert_eq!(fs::metadata(&part).unwrap().len(), expected as u64);
            println!("A wrote {expected} bytes");
        }

        a.set_paused(42, true, &sink);
        let paused = fs::read(&part).unwrap();
        assert!(p.paused.load(Ordering::Acquire));
        assert!(timeout(QUIET, updates.recv()).await.is_err());
        assert_eq!(fs::read(&part).unwrap(), paused);
        println!("A manual pause held at {} bytes for {QUIET:?}", paused.len());
        a.set_paused(42, false, &sink);
        let resumed = timeout(DEADLINE, updates.recv()).await.unwrap().unwrap();
        assert_eq!(resumed, paused.len() + BLOCK);
        assert!(!p.paused.load(Ordering::Acquire));
        assert!(!a.manually_paused(42));
        println!("A resumed to {resumed} bytes, switching while active");

        timeout(DEADLINE, a.suspend(true)).await.unwrap().unwrap();
        assert!(p.suspend.load(Ordering::Acquire) && p.ended.load(Ordering::Acquire));
        assert!(!p.cancel.load(Ordering::Acquire));
        assert!(a.active.is_none());
        assert_eq!(timeout(DEADLINE, updates.recv()).await.unwrap(), None);
        let saved = fs::read(&part).unwrap();
        assert_eq!(saved.len(), resumed);
        assert_eq!(saved.as_slice(), &data[..resumed]);
        drop(a);

        let mut b = Transfers::open(b_path.clone());
        b.restore(&apps);
        assert!(b.next(&apps, &sink).is_none());
        assert!(b.queue.is_empty() && b.active.is_none() && !b_path.exists());
        sleep(QUIET).await;
        assert_eq!(fs::read(&part).unwrap(), saved);
        println!("B received no jobs, A worker joined and file unchanged at {resumed} bytes");

        let mut back = Transfers::open(a_path.clone());
        back.restore(&apps);
        let (req, _) = back.next(&apps, &sink).unwrap();
        assert_eq!(req.app_id, 42);
        assert!(!back.manually_paused(42));
        let (active, mut updates) = writer(req, data.clone());
        let p = active.progress.clone();
        back.active = Some(active);
        assert_eq!(timeout(DEADLINE, updates.recv()).await.unwrap(), Some(resumed));
        let (id, result) = timeout(DEADLINE, back.finished()).await.unwrap();
        assert_eq!(id, 42);
        result.unwrap();
        assert_eq!(p.written.load(Ordering::Acquire) as usize, data.len() - resumed);
        assert_eq!(fs::read(&part).unwrap().as_slice(), data.as_ref());
        println!("A restarted at {resumed}, wrote {} more bytes, all {} bytes match", data.len() - resumed, data.len());
        back.persist().unwrap();
        assert!(!a_path.exists());
        fs::remove_file(part).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
