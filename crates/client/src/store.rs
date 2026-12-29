//! Saved logins ("remember me").
//!
//! The account list (name, Steam ID, display name, avatar) is a file in the
//! user's config folder, readable only by them. The credentials — the refresh
//! token and Steam Guard data — are stored in the OS credential store
//! (Secret Service / GNOME Keyring / KWallet on Linux, Credential Manager on
//! Windows, Keychain on macOS), encrypted and locked with the user's login.
//!
//! New sign-ins never fall back to a file. Only a verified keyring import
//! can remove a legacy credential file. Metadata reads never authenticate
//! from that file, even if the keyring is unavailable.

#[cfg(windows)]
mod protected {
    use std::{io, path::Path, ptr};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    const MAGIC: &[u8] = b"RustSteam-DPAPI-01:";
    // Bind the blob to the current Windows user. No machine scope or UI.
    fn dpapi(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| io::Error::other("legacy data too large"))?,
            pbData: bytes.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
        // SAFETY: the input is valid for this synchronous call. Windows allocates
        // the output, copied and freed using LocalFree before the slice expires.
        unsafe {
            let ok = if protect {
                CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            } else {
                CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            };
            if ok == 0 || output.pbData.is_null() {
                return Err(io::Error::last_os_error());
            }
            let value = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Ok(value)
        }
    }

    pub(super) fn open(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        if let Some(cipher) = bytes.strip_prefix(MAGIC) { dpapi(cipher, false) } else { Ok(bytes) }
    }

    pub(super) fn seal_existing(path: &Path) {
        if seal(path).is_err() {
            tracing::warn!("Could not protect pending sign-in migration; original file retained");
        }
    }

    fn seal(path: &Path) -> io::Result<()> {
        if !std::fs::symlink_metadata(path)?.file_type().is_file() {
            return Err(io::Error::other("legacy sign-in file unavailable"));
        }
        let bytes = std::fs::read(path)?;
        if bytes.starts_with(MAGIC) {
            return Ok(());
        }
        let mut sealed = MAGIC.to_vec();
        sealed.extend(dpapi(&bytes, true)?);
        if open(sealed.clone())? != bytes || std::fs::read(path)? != bytes {
            return Err(io::Error::other("could not verify sign-in migration"));
        }
        super::write_private_checked(path, &sealed, |tmp| {
            if open(std::fs::read(tmp)?)? != bytes {
                return Err(io::Error::other("could not verify protected file"));
            }
            Ok(())
        })
    }
}

use model::SteamId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedAccount {
    pub account_name: String,
    pub steam_id: SteamId,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub avatar_hash: Option<String>,
    /// From the credential store ([`credentials`]); empty from [`load`] and
    /// [`find`]. Read from old plaintext files only to move it out of them.
    #[serde(default, skip_serializing)]
    pub refresh_token: String,
    /// Like `refresh_token`.
    #[serde(default, skip_serializing)]
    pub guard_data: Option<String>,
}

impl std::fmt::Debug for SavedAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedAccount")
            .field("account_name", &self.account_name)
            .field("steam_id", &self.steam_id)
            .field("persona_name", &self.persona_name)
            .field("avatar_hash", &self.avatar_hash)
            .field("refresh_token", &"[REDACTED]")
            .field("guard_data", &self.guard_data.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

fn fallback_config_dir() -> PathBuf {
    #[cfg(unix)]
    {
        // SAFETY: `getuid()` has no preconditions and never fails.
        let uid = unsafe { libc::getuid() };
        PathBuf::from(format!("/tmp/steaminrust-{uid}"))
    }
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("SteamInRust"))
            .unwrap_or_else(|| std::env::temp_dir().join("SteamInRust"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::env::temp_dir().join("SteamInRust")
    }
}

fn resolve_config_dir(primary: Option<PathBuf>) -> PathBuf {
    let dir = primary.filter(|p| !p.as_os_str().is_empty() && p != Path::new(".")).unwrap_or_else(fallback_config_dir);
    let _ = ensure_private_dir_at(&dir, None);
    dir
}

pub fn config_dir() -> PathBuf {
    resolve_config_dir(directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust").map(|d| d.config_dir().to_path_buf()))
}

pub(crate) fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    let base = directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(fallback_config_dir);
    ensure_private_dir_at(dir, Some(&base))
}

fn ensure_private_dir_at(dir: &Path, base: Option<&Path>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true).mode(0o700);
        b.create(dir)?;
        let uid = unsafe { libc::getuid() };
        let tighten = |p: &Path| -> std::io::Result<()> {
            let meta = std::fs::symlink_metadata(p)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "config directory is a symlink or not a directory"));
            }
            if meta.uid() != uid {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "config directory owned by another user"));
            }
            if meta.permissions().mode() & 0o777 != 0o700 {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        };
        if let Some(root) = base.filter(|r| dir.starts_with(r)) {
            let mut cur = root.to_path_buf();
            if cur.exists() {
                tighten(&cur)?;
            }
            if let Ok(rel) = dir.strip_prefix(root) {
                for comp in rel.components() {
                    cur.push(comp);
                    tighten(&cur)?;
                }
            }
        } else {
            tighten(dir)?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = base;
        std::fs::create_dir_all(dir)
    }
}

fn accounts_path(dir: &Path) -> PathBuf {
    dir.join("accounts.json")
}

fn credentials_path(dir: &Path) -> PathBuf {
    dir.join("credentials.json")
}

// Serialize the read/modify/write sequence for migration and account changes.
// The UI may read metadata at any time without prompting to open the keyring.
static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> std::io::Result<T> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(std::io::Error::other("expected a regular sign-in file"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    }
    let bytes = std::fs::read(path)?;
    #[cfg(windows)]
    let bytes = protected::open(bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| std::io::Error::other("invalid sign-in data"))
}

pub fn load() -> Vec<SavedAccount> {
    load_with(&config_dir())
}

fn load_with(dir: &Path) -> Vec<SavedAccount> {
    let mut list: Vec<SavedAccount> = read_json(&accounts_path(dir)).unwrap_or_default();
    for a in &mut list {
        a.refresh_token.clear();
        a.guard_data = None;
    }
    list
}

fn has_legacy_secret(a: &SavedAccount) -> bool {
    !a.refresh_token.is_empty() || a.guard_data.is_some()
}

/// Never overwrite an unreadable file or pending inline migration.
fn editable_accounts(dir: &Path) -> Option<Vec<SavedAccount>> {
    let list: Vec<SavedAccount> = read_json(&accounts_path(dir)).ok()?;
    (!list.iter().any(has_legacy_secret)).then_some(list)
}

pub fn credentials(account: &str) -> Option<SavedAccount> {
    credentials_with(&config_dir(), &secrets::OsKeyring, account)
}

fn credentials_with(dir: &Path, backend: &impl SecretBackend, account: &str) -> Option<SavedAccount> {
    let mut acc = find_with(dir, account)?;
    if let Ok((token, guard)) = backend.load(&acc.account_name) {
        acc.refresh_token = token.unwrap_or_default();
        acc.guard_data = guard;
    }
    Some(acc)
}

/// SavedAccount::serialize always omits both credential fields.
fn write_at(dir: &Path, list: &[SavedAccount]) -> bool {
    serde_json::to_vec_pretty(list).ok().is_some_and(|json| write_private(&accounts_path(dir), &json).is_ok())
}

fn save_verified(backend: &impl SecretBackend, account: &str, token: &str, guard: Option<&str>) -> bool {
    let guard = guard.filter(|g| !g.is_empty());
    backend.save(account, token, guard).is_ok()
        && backend.load(account).is_ok_and(|(saved, extra)| {
            saved.as_deref().unwrap_or_default() == token && extra.as_deref() == guard
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySecret {
    refresh_token: String,
    #[serde(default)]
    guard_data: Option<String>,
}

/// Runs on the session worker, never on a metadata-only lookup.
pub(crate) fn migrate_legacy() -> bool {
    let ok = migrate_with(&config_dir(), &secrets::OsKeyring);
    PENDING.store(!ok, Ordering::Release);
    ok
}

use std::sync::atomic::{AtomicBool, Ordering};
static PENDING: AtomicBool = AtomicBool::new(false);
static UNSAVED: AtomicBool = AtomicBool::new(false);
static FORGET_ERROR: AtomicBool = AtomicBool::new(false);
pub const MIGRATION_FAILED: &str = "Some older sign-ins could not be moved to the secure store. Keep the profile private, unlock the store and restart RustSteam.";
pub const NOT_SAVED: &str = "Secure sign-in could not be saved. You may need to sign in again next time.";
pub fn warning() -> Option<&'static str> {
    if PENDING.load(Ordering::Acquire) {
        Some(MIGRATION_FAILED)
    } else if FORGET_ERROR.load(Ordering::Acquire) {
        Some(FORGET_FAILED)
    } else if UNSAVED.load(Ordering::Acquire) {
        Some(NOT_SAVED)
    } else {
        None
    }
}

fn migrate_with(dir: &Path, backend: &impl SecretBackend) -> bool {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if migrate_into_keyring(dir, backend) {
        return true;
    }
    // Preserve the original data for a retry when the vault becomes available.
    // These are pre-existing files. No new credentials are ever written here.
    #[cfg(windows)]
    {
        if read_json::<Vec<SavedAccount>>(&accounts_path(dir)).is_ok_and(|list| list.iter().any(has_legacy_secret)) {
            protected::seal_existing(&accounts_path(dir));
        }
        if read_json::<BTreeMap<String, LegacySecret>>(&credentials_path(dir)).is_ok_and(|map| !map.is_empty()) {
            protected::seal_existing(&credentials_path(dir));
        }
    }
    false
}

fn migrate_into_keyring(dir: &Path, backend: &impl SecretBackend) -> bool {
    let Ok(list) = read_json::<Vec<SavedAccount>>(&accounts_path(dir)) else { return false };
    let path = credentials_path(dir);
    let Ok(legacy) = read_json::<BTreeMap<String, LegacySecret>>(&path) else { return false };
    // Never resurrect a forgotten account or accept a file with unrecognised keys.
    if legacy.keys().any(|key| !list.iter().any(|a| a.account_name.to_lowercase() == *key)) {
        return false;
    }
    for a in &list {
        let (token, guard) = if let Some(old) = legacy.get(&a.account_name.to_lowercase()) {
            if (!a.refresh_token.is_empty() && old.refresh_token != a.refresh_token)
                || matches!((&a.guard_data, &old.guard_data), (Some(a), Some(b)) if a != b) {
                return false;
            }
            (old.refresh_token.as_str(), old.guard_data.as_deref().or(a.guard_data.as_deref()))
        } else if has_legacy_secret(a) {
            (a.refresh_token.as_str(), a.guard_data.as_deref())
        } else {
            continue;
        };
        // There is no reliable timestamp to decide which copy is newer.
        // If they disagree, retain both for recovery rather than guessing.
        let Ok((current, current_guard)) = backend.load(&a.account_name) else { return false };
        if current.as_deref().is_some_and(|t| !t.is_empty() && !token.is_empty() && t != token)
            || matches!((current_guard.as_deref(), guard), (Some(a), Some(b)) if a != b) {
            return false;
        }
        let token = if token.is_empty() { current.as_deref().unwrap_or_default() } else { token };
        if !save_verified(backend, &a.account_name, token, guard.or(current_guard.as_deref())) {
            return false;
        }
    }
    if list.iter().any(has_legacy_secret) && !write_at(dir, &list) {
        return false;
    }
    if legacy.is_empty() && !path.exists() {
        return true;
    }
    // Never serialize even a subset of the plaintext legacy data.
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

fn open_unique_temp(dir: &Path, base_name: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(pid);
        h.write_u64(seq);
        let tag = h.finish();
        let candidate = dir.join(format!(".{base_name}.{pid}-{seq}-{tag:016x}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(f) => return Ok((f, candidate)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not create unique temporary file"))
}

/// Replace `path` with `bytes`, mode 0600 on Unix inside a 0700 parent dir,
/// using a unique `O_EXCL` temporary file.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_private_checked(path, bytes, |_| Ok(()))
}

fn write_private_checked(path: &Path, bytes: &[u8], check: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory"))?;
    ensure_private_dir(dir)?;
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "refusing to overwrite symlink"));
        }
    }
    let base_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let (mut f, tmp) = open_unique_temp(dir, base_name)?;
    let res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    drop(f);
    if let Err(e) = res.and_then(|_| check(&tmp)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Copy `src` to `dst` with mode 0600 on Unix inside 0700 parent directories.
pub(crate) fn copy_private(src: &Path, dst: &Path) -> std::io::Result<()> {
    let dir = dst.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory"))?;
    ensure_private_dir(dir)?;
    let mut reader = std::fs::File::open(src)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(dst)?;
    let result = std::io::copy(&mut reader, &mut file).and_then(|_| file.sync_all());
    if result.is_err() {
        drop(file);
        let _ = std::fs::remove_file(dst);
    }
    result
}

pub fn find(account: &str) -> Option<SavedAccount> {
    find_with(&config_dir(), account)
}

fn find_with(dir: &Path, account: &str) -> Option<SavedAccount> {
    load_with(dir).into_iter().find(|a| a.account_name.eq_ignore_ascii_case(account))
}

/// False means the current session can continue but persistent sign-in failed.
pub fn upsert(acc: SavedAccount) -> bool {
    let saved = upsert_with(&config_dir(), &secrets::OsKeyring, acc);
    UNSAVED.store(!saved, Ordering::Release);
    saved
}

fn upsert_with(dir: &Path, backend: &impl SecretBackend, mut acc: SavedAccount) -> bool {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut list) = editable_accounts(dir) else { return false };
    let saved = if acc.refresh_token.is_empty() {
        true
    } else {
        let guard = match acc.guard_data.take() {
            Some(data) => Ok(Some(data)),
            None => backend.load(&acc.account_name).map(|(_, old_guard)| old_guard),
        };
        guard.is_ok_and(|g| save_verified(backend, &acc.account_name, &acc.refresh_token, g.as_deref()))
    };
    acc.refresh_token.clear();
    acc.guard_data = None;
    if let Some(old) = list.iter().find(|a| a.account_name.eq_ignore_ascii_case(&acc.account_name)) {
        if acc.persona_name.is_empty() {
            acc.persona_name = old.persona_name.clone();
        }
        if acc.avatar_hash.is_none() {
            acc.avatar_hash = old.avatar_hash.clone();
        }
    }
    list.retain(|a| !a.account_name.eq_ignore_ascii_case(&acc.account_name));
    list.insert(0, acc);
    write_at(dir, &list) && saved
}

pub fn update(account: &str, f: impl FnOnce(&mut SavedAccount)) {
    update_with(&config_dir(), account, f);
}

fn update_with(dir: &Path, account: &str, f: impl FnOnce(&mut SavedAccount)) {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut list) = editable_accounts(dir) else { return };
    if let Some(a) = list.iter_mut().find(|a| a.account_name.eq_ignore_ascii_case(account)) {
        f(a);
        if !write_at(dir, &list) {
            tracing::warn!("Failed to update account metadata");
        }
    }
}

pub const FORGET_FAILED: &str = "The secure store could not forget this sign-in. Unlock the store and restart RustSteam before trying again.";

/// Do not report a successful deletion or orphan a legacy credential on failure.
pub fn remove(account: &str) {
    let removed = remove_with(&config_dir(), &secrets::OsKeyring, account);
    FORGET_ERROR.store(!removed, Ordering::Release);
}

fn remove_with(dir: &Path, backend: &impl SecretBackend, account: &str) -> bool {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut list) = editable_accounts(dir) else { return false };
    if credentials_path(dir).try_exists().unwrap_or(true) || backend.delete(account).is_err() {
        return false;
    }
    list.retain(|a| !a.account_name.eq_ignore_ascii_case(account));
    write_at(dir, &list)
}

trait SecretBackend {
    fn load(&self, account: &str) -> Result<(Option<String>, Option<String>), String>;
    fn save(&self, account: &str, refresh_token: &str, guard_data: Option<&str>) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;
}

/// The OS credential store. Each account has two entries (refresh token,
/// Steam Guard data), keyed by the lowercase account name.
mod secrets {
    use super::SecretBackend;

    const SERVICE: &str = "dev.SteamInRust.SteamInRust";

    pub struct OsKeyring;

    fn entry(kind: &str, account: &str) -> keyring::Result<keyring::Entry> {
        keyring::Entry::new(&format!("{SERVICE}.{kind}"), &account.to_lowercase())
    }

    fn get(kind: &str, account: &str) -> keyring::Result<Option<String>> {
        match entry(kind, account)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn set(kind: &str, account: &str, value: Option<&str>) -> keyring::Result<()> {
        let e = entry(kind, account)?;
        match value {
            Some(v) if !v.is_empty() => e.set_password(v),
            _ => match e.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(err) => Err(err),
            },
        }
    }

    use std::sync::atomic::{AtomicBool, Ordering};

    static KEYRING_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

    static ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn access<T>(operation: impl FnOnce() -> keyring::Result<T>) -> Result<T, String> {
        // Concurrent first reads must share the outcome of a single unlock prompt.
        let _access = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
        if KEYRING_UNAVAILABLE.load(Ordering::Acquire) {
            return Err("keyring unavailable this session".into());
        }
        operation().map_err(|error| {
            KEYRING_UNAVAILABLE.store(true, Ordering::Release);
            tracing::debug!("OS credential store unavailable this session: {error}");
            error.to_string()
        })
    }

    impl SecretBackend for OsKeyring {
        fn load(&self, account: &str) -> Result<(Option<String>, Option<String>), String> {
            access(|| Ok((get("refresh-token", account)?, get("guard-data", account)?)))
        }

        fn save(&self, account: &str, refresh_token: &str, guard_data: Option<&str>) -> Result<(), String> {
            access(|| {
                set("refresh-token", account, Some(refresh_token))?;
                set("guard-data", account, guard_data)
            })
        }

        fn delete(&self, account: &str) -> Result<(), String> {
            access(|| {
                set("refresh-token", account, None)?;
                set("guard-data", account, None)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_impls_redact_passwords_codes_keys_and_tokens() {
        let login = crate::Command::LoginPassword { account: "alice".into(), password: "super_secret_pw".into() };
        let login_dbg = format!("{login:?}");
        assert!(login_dbg.contains("alice"));
        assert!(!login_dbg.contains("super_secret_pw"), "password leaked in Command Debug: {login_dbg}");

        let code = crate::Command::SubmitCode("987654".into());
        assert!(!format!("{code:?}").contains("987654"), "Steam Guard code leaked in Command Debug");

        let key = crate::Command::ActivateKey { key: "AAAAA-BBBBB-CCCCC".into() };
        assert!(!format!("{key:?}").contains("AAAAA-BBBBB-CCCCC"), "CD key leaked in Command Debug");

        let saved = SavedAccount {
            account_name: "alice".into(),
            steam_id: 76561198000000001,
            persona_name: "Alice".into(),
            avatar_hash: None,
            refresh_token: "test-rt".into(),
            guard_data: Some("test-sg".into()),
        };
        let saved_dbg = format!("{saved:?}");
        assert!(saved_dbg.contains("alice"));
        assert!(!saved_dbg.contains("test-rt"), "refresh_token leaked in SavedAccount Debug: {saved_dbg}");
        assert!(!saved_dbg.contains("test-sg"), "guard_data leaked in SavedAccount Debug: {saved_dbg}");
    }

    #[cfg(unix)]
    #[test]
    fn write_private_uses_excl_temp_and_0700_0600_perms() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sir-store-sec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("cfg").join("offline").join("123");
        std::fs::create_dir_all(&sub).unwrap();
        // Start with loose 0755 permissions to verify write_private tightens it to 0700!
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();

        let target = sub.join("account.json");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "untouched").unwrap();
        // Plant the old predictable `.tmp` symlink (`account.tmp`).
        std::os::unix::fs::symlink(&victim, target.with_extension("tmp")).unwrap();

        write_private(&target, b"{\"ok\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched", "predictable .tmp symlink was followed!");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"ok\":true}");
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777, 0o700);

        // Verify copy_private (used by cloud-backups) sets 0600 even from a 0644 source!
        let src_save = dir.join("save.dat");
        std::fs::write(&src_save, b"save-bytes").unwrap();
        std::fs::set_permissions(&src_save, std::fs::Permissions::from_mode(0o644)).unwrap();
        let bkp = dir.join("cfg").join("cloud-backups").join("570").join("99").join("save.dat");
        copy_private(&src_save, &bkp).unwrap();
        assert_eq!(std::fs::metadata(&bkp).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(bkp.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

        // Verify offline::write sets 0600!
        let off = dir.join("cfg").join("offline").join("123").join("playtime.json");
        crate::offline::write(&off, &vec![1u32, 2, 3]);
        assert_eq!(std::fs::metadata(&off).unwrap().permissions().mode() & 0o777, 0o600);

        // Verify config_dir fallback never returns "." and enforces 0700 `/tmp/steaminrust-<uid>`!
        let fb = resolve_config_dir(None);
        let uid = unsafe { libc::getuid() };
        assert_eq!(fb, PathBuf::from(format!("/tmp/steaminrust-{uid}")));
        assert_eq!(std::fs::metadata(&fb).unwrap().permissions().mode() & 0o777, 0o700);

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct MockKeyring {
        available: std::sync::atomic::AtomicBool,
        entries: std::sync::Mutex<BTreeMap<String, (String, Option<String>)>>,
    }

    impl MockKeyring {
        fn available() -> Self {
            Self {
                available: std::sync::atomic::AtomicBool::new(true),
                entries: std::sync::Mutex::new(BTreeMap::new()),
            }
        }

        fn unavailable() -> Self {
            Self {
                available: std::sync::atomic::AtomicBool::new(false),
                entries: std::sync::Mutex::new(BTreeMap::new()),
            }
        }

        fn set_available(&self, on: bool) {
            self.available.store(on, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl SecretBackend for MockKeyring {
        fn load(&self, account: &str) -> Result<(Option<String>, Option<String>), String> {
            if !self.available.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no secret service daemon".into());
            }
            let guard = self.entries.lock().unwrap();
            match guard.get(&account.to_lowercase()) {
                Some((t, g)) => Ok((Some(t.clone()), g.clone())),
                None => Ok((None, None)),
            }
        }

        fn save(&self, account: &str, refresh_token: &str, guard_data: Option<&str>) -> Result<(), String> {
            if !self.available.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no secret service daemon".into());
            }
            let mut guard = self.entries.lock().unwrap();
            guard.insert(
                account.to_lowercase(),
                (refresh_token.to_string(), guard_data.filter(|g| !g.is_empty()).map(str::to_string)),
            );
            Ok(())
        }

        fn delete(&self, account: &str) -> Result<(), String> {
            if !self.available.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("no secret service daemon".into());
            }
            self.entries.lock().unwrap().remove(&account.to_lowercase());
            Ok(())
        }
    }

    fn temp_store_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sir-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_account(name: &str, token: &str, guard: Option<&str>) -> SavedAccount {
        SavedAccount {
            account_name: name.into(),
            steam_id: 76561198000000001,
            persona_name: "Alice".into(),
            avatar_hash: Some("deadbeef".into()),
            refresh_token: token.into(),
            guard_data: guard.map(str::to_string),
        }
    }

    #[test]
    fn metadata_operations_never_return_legacy_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let legacy = br#"[{"account_name":"Alice","steam_id":7,"refresh_token":"secret","guard_data":"guard"}]"#;
        std::fs::write(accounts_path(dir), legacy).unwrap();
        assert!(!has_legacy_secret(&find_with(dir, "alice").unwrap()));
        update_with(dir, "alice", |acc| acc.persona_name = "changed".into());
        assert_eq!(std::fs::read(accounts_path(dir)).unwrap(), legacy);
    }

    #[test]
    fn keyring_store_roundtrip_never_writes_tokens_to_disk() {
        let dir = temp_store_dir("keyring-roundtrip");
        let keyring = MockKeyring::available();

        upsert_with(&dir, &keyring, sample_account("Alice", "tok-1", Some("guard-1")));

        // accounts.json must not contain secrets, and no fallback file should exist.
        let accounts_raw = std::fs::read_to_string(accounts_path(&dir)).unwrap();
        assert!(!accounts_raw.contains("tok-1"));
        assert!(!accounts_raw.contains("guard-1"));
        assert!(!credentials_path(&dir).exists());

        // load() returns metadata without secrets; credentials() fetches from keyring (case-insensitive).
        let loaded = load_with(&dir);
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].refresh_token.is_empty());
        assert!(loaded[0].guard_data.is_none());

        let creds = credentials_with(&dir, &keyring, "alice").unwrap();
        assert_eq!(creds.refresh_token, "tok-1");
        assert_eq!(creds.guard_data.as_deref(), Some("guard-1"));

        // Updating refresh token without guard_data preserves existing guard_data.
        upsert_with(&dir, &keyring, sample_account("Alice", "tok-2", None));
        let creds2 = credentials_with(&dir, &keyring, "ALICE").unwrap();
        assert_eq!(creds2.refresh_token, "tok-2");
        assert_eq!(creds2.guard_data.as_deref(), Some("guard-1"));

        // remove() clears both accounts.json and keyring.
        remove_with(&dir, &keyring, "alice");
        assert!(load_with(&dir).is_empty());
        assert!(keyring.entries.lock().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_keyring_does_not_create_plaintext_or_claim_success() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let keyring = MockKeyring::unavailable();
        for guard in [None, Some("guard-1")] {
            assert!(!upsert_with(dir, &keyring, sample_account("Alice", "tok-1", guard)));
            assert!(!credentials_path(dir).exists());
            for file in std::fs::read_dir(dir).unwrap() {
                let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
                assert!(!text.contains("tok-1") && !text.contains("guard-1"));
            }
        }
        assert!(!has_legacy_secret(&credentials_with(dir, &keyring, "Alice").unwrap()));
        assert!(!remove_with(dir, &keyring, "Alice"));
        assert!(find_with(dir, "Alice").is_some());
        keyring.set_available(true);
        assert!(upsert_with(dir, &keyring, sample_account("Alice", "new", None)));
        assert!(remove_with(dir, &keyring, "Alice"));
    }

    #[test]
    fn legacy_accounts_and_fallback_require_verified_migration() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let inline = br#"[{"account_name":"Alice","steam_id":7,"refresh_token":"old-1","guard_data":"guard-1"},{"account_name":"Bob","steam_id":8}]"#;
        let old = br#"{"bob":{"refresh_token":"old-2","guard_data":"guard-2"}}"#;
        std::fs::write(accounts_path(dir), inline).unwrap();
        std::fs::write(credentials_path(dir), old).unwrap();
        let keyring = MockKeyring::unavailable();
        assert!(!migrate_with(dir, &keyring));
        #[cfg(windows)]
        for (path, expected) in [(accounts_path(dir), inline.as_slice()), (credentials_path(dir), old.as_slice())] {
            let bytes = std::fs::read(path).unwrap();
            assert!(!bytes.windows(4).any(|s| s == b"old-"));
            assert_eq!(protected::open(bytes).unwrap(), expected);
        }
        for name in ["Alice", "Bob"] {
            assert!(!has_legacy_secret(&credentials_with(dir, &keyring, name).unwrap()));
        }
        keyring.set_available(true);
        assert!(migrate_with(dir, &keyring));
        assert!(migrate_with(dir, &keyring));
        assert!(!credentials_path(dir).exists());
        let meta = std::fs::read_to_string(accounts_path(dir)).unwrap();
        assert!(!meta.contains("old-") && !meta.contains("guard-"));
        for (name, token, guard) in [("alice","old-1","guard-1"), ("BOB","old-2","guard-2")] {
            let acc = credentials_with(dir, &keyring, name).unwrap();
            assert_eq!(acc.refresh_token, token);
            assert_eq!(acc.guard_data.as_deref(), Some(guard));
        }
    }

    #[test]
    fn malformed_or_unverified_legacy_data_is_not_destroyed() {
        struct NoWrite;
        impl SecretBackend for NoWrite {
            fn load(&self, _: &str) -> Result<(Option<String>, Option<String>), String> { Ok((None, None)) }
            fn save(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> { Ok(()) }
            fn delete(&self, _: &str) -> Result<(), String> { panic!("unexpected delete") }
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_at(dir, &[sample_account("Alice", "", None)]);
        for old in [r#"{"alice":{"refresh_token":"old"}}"#, "{", r#"{"bob":{"refresh_token":"other"}}"#] {
            std::fs::write(credentials_path(dir), old).unwrap();
            assert!(!migrate_with(dir, &NoWrite));
            let raw = std::fs::read(credentials_path(dir)).unwrap();
            #[cfg(windows)]
            let raw = protected::open(raw).unwrap();
            assert_eq!(raw, old.as_bytes());
        }
    }

    #[test]
    fn migration_does_not_overwrite_newer_keyring_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let keyring = MockKeyring::available();
        assert!(upsert_with(dir, &keyring, sample_account("Alice", "fresh", Some("fresh-guard"))));
        std::fs::write(credentials_path(dir), r#"{"alice":{"refresh_token":"stale"}}"#).unwrap();
        assert!(!migrate_with(dir, &keyring));
        assert_eq!(credentials_with(dir, &keyring, "Alice").unwrap().refresh_token, "fresh");
        let old: BTreeMap<String, LegacySecret> = read_json(&credentials_path(dir)).unwrap();
        assert_eq!(old["alice"].refresh_token, "stale");
        // Once the same value has been verified, retry can finish safely.
        keyring.save("Alice", "stale", None).unwrap();
        assert!(migrate_with(dir, &keyring));
        assert!(!credentials_path(dir).exists());
    }
}
