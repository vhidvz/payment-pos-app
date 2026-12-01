//! Persistent, user-editable application settings.
//!
//! Stored as pretty JSON in the platform config directory
//! (e.g. `~/.config/ledger-pos/settings.json`), editable from the UI, the REST
//! API, or a text editor. Changes are broadcast on a watch channel so the HTTP
//! server can rebind and the shell can re-apply autostart without restarting.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use utoipa::ToSchema;

use crate::migrate::{
    commit_upgrade, keep_invalid, newer_message, newer_on_disk, read_and_upgrade, record, stamp,
    FileStatus, Loaded, MigrateLock, MigrationRecord, Outcome, Step,
};

pub const SETTINGS_SCHEMA: u32 = 2;
/// 0 → 1: 0.1.0's file, unchanged in shape; only the version is stamped.
/// 1 → 2: one configuration per terminal kind becomes one named reader per kind.
pub const SETTINGS_STEPS: &[Step] = &[
    Step { to: 1, apply: crate::migrate::noop },
    Step { to: 2, apply: configs_to_instances },
];

/// Reader names a route already uses: `/api/v1/providers/active` would shadow a reader so named.
pub const RESERVED_NAMES: &[&str] = &["active"];

/// 1 → 2. Every kind this build drives becomes a reader **named after its kind**, so every URL a
/// 1.2 caller used still answers — `/providers/saman-ssp1126/…` as much as `/providers/active/…`.
/// Both built-in readers are created whether or not 1.2 had a configuration for them, because
/// both answered at their URL on every 1.2 install. A configuration of a kind this build no
/// longer knows is dropped here; the backup the migration writes still holds it.
fn configs_to_instances(doc: &mut Value) -> Result<(), String> {
    let root = doc.as_object_mut().ok_or("settings is not a JSON object")?;
    let providers = root
        .entry("providers")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let providers = providers.as_object_mut().ok_or("providers is not a JSON object")?;
    if providers.contains_key("instances") {
        return Ok(());
    }
    let configs = match providers.remove("configs") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let instances = crate::providers::KINDS
        .iter()
        .map(|k| {
            serde_json::json!({ "id": k, "kind": k, "config": configs.get(*k).cloned().unwrap_or(Value::Null) })
        })
        .collect();
    providers.insert("instances".into(), Value::Array(instances));
    Ok(())
}

/// A settings body in 1.2's shape (`providers.configs`, no `instances`) — from an older console or
/// a script — converted as the file would be, rather than read as "no readers" and reset.
pub fn upgrade_body(doc: &mut Value) -> Result<(), String> {
    let old = doc
        .get("providers")
        .is_some_and(|p| p.get("configs").is_some() && p.get("instances").is_none());
    if old {
        configs_to_instances(doc)
    } else {
        Ok(())
    }
}

pub const DEFAULT_PORT: u16 = 4373;
pub const APP_DIR_NAME: &str = "ledger-pos";

fn d_host() -> String { "127.0.0.1".into() }
fn d_port() -> u16 { DEFAULT_PORT }
fn d_true() -> bool { true }
/// The console's own webview origins (Linux/macOS use tauri://, Windows http://tauri.localhost).
/// `posd` answers them whatever `corsAllowedOrigins` says — the console reaches the API
/// from them, so a list narrowed to one shop site would otherwise cut the console off.
pub const CONSOLE_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];

fn d_cors_origins() -> Vec<String> {
    let mut origins: Vec<String> = CONSOLE_ORIGINS.iter().map(|o| (*o).into()).collect();
    // Nuxt dev server
    origins.extend(["http://localhost:14373".into(), "http://127.0.0.1:14373".into()]);
    origins
}
fn d_active_provider() -> String { "sandbox".into() }

/// HTTP API settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerSettings {
    /// Interface to bind. Keep 127.0.0.1 unless other machines must reach the API.
    pub host: String,
    /// TCP port for the REST API. Default 4373.
    pub port: u16,
    /// Browser origins allowed by CORS. Non-browser clients (curl, scripts,
    /// desktop apps) are unaffected by CORS either way.
    pub cors_allowed_origins: Vec<String>,
    /// Allow every origin. Convenient, but any web page you visit could then call
    /// this API from your browser — leave off unless you understand that.
    pub cors_allow_all: bool,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            host: d_host(),
            port: d_port(),
            cors_allowed_origins: d_cors_origins(),
            cors_allow_all: false,
        }
    }
}

/// Desktop shell behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct AppBehaviorSettings {
    /// Closing the window hides to the system tray instead of quitting.
    pub minimize_to_tray_on_close: bool,
    /// Launch at login/boot (applied through the OS autostart mechanism).
    pub start_at_boot: bool,
    /// Start with the window hidden (tray only).
    pub start_minimized: bool,
    /// Set once the desktop-integration offer has been answered, so an AppImage
    /// run that the user chose not to integrate does not ask again at every launch.
    pub install_prompt_dismissed: bool,
}

impl Default for AppBehaviorSettings {
    fn default() -> Self {
        Self {
            minimize_to_tray_on_close: d_true(),
            start_at_boot: false,
            start_minimized: false,
            install_prompt_dismissed: false,
        }
    }
}

/// One card reader: the name callers use, the kind of terminal it drives, and its settings.
/// A PC may hold several of one kind — a repair shop's two Saman readers, say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInstance {
    /// `a-z`, `0-9` and `-`, 1–32 characters, unique: the `{id}` of `/api/v1/providers/{id}/…`.
    pub id: String,
    /// The terminal kind (`saman-ssp1126`, `sandbox`), fixed when the reader is added.
    pub kind: String,
    /// That kind's configuration object (see the reader's `configSchema`).
    #[serde(default)]
    #[schema(value_type = Object)]
    pub config: Value,
}

/// The readers, and which one `/api/v1/providers/active` means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ProvidersSettings {
    /// The reader used by default (`/api/v1/providers/active` routes).
    pub active: String,
    pub instances: Vec<ProviderInstance>,
}

impl ProvidersSettings {
    pub fn instance(&self, id: &str) -> Option<&ProviderInstance> {
        self.instances.iter().find(|i| i.id == id)
    }

    /// The reader's configuration, `null` when it has none or does not exist.
    pub fn config_of(&self, id: &str) -> Value {
        self.instance(id).map(|i| i.config.clone()).unwrap_or(Value::Null)
    }

    /// Replace one reader's configuration; false when there is no such reader.
    pub fn set_config(&mut self, id: &str, config: Value) -> bool {
        match self.instances.iter_mut().find(|i| i.id == id) {
            Some(i) => {
                i.config = config;
                true
            }
            None => false,
        }
    }
}

/// A fresh install: one reader of each kind, named after it.
fn d_instances() -> Vec<ProviderInstance> {
    crate::providers::KINDS
        .iter()
        .map(|k| ProviderInstance { id: (*k).into(), kind: (*k).into(), config: Value::Null })
        .collect()
}

impl Default for ProvidersSettings {
    fn default() -> Self {
        Self {
            active: d_active_provider(),
            instances: d_instances(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub server: ServerSettings,
    pub app: AppBehaviorSettings,
    pub providers: ProvidersSettings,
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid settings: {0}")]
    Invalid(String),
    #[error("failed to persist settings: {0}")]
    Io(#[from] std::io::Error),
    /// The file belongs to a newer version: never written (spec §2.3).
    #[error("{0}")]
    ReadOnly(String),
}

pub fn validate(s: &Settings) -> Result<(), SettingsError> {
    if s.server.port == 0 {
        return Err(SettingsError::Invalid("server.port must be 1-65535".into()));
    }
    if s.server.host.trim().is_empty() {
        return Err(SettingsError::Invalid("server.host must not be empty".into()));
    }
    let mut seen = std::collections::HashSet::new();
    for i in &s.providers.instances {
        if !valid_name(&i.id) {
            return Err(SettingsError::Invalid(format!(
                "reader name '{}' must be 1-32 characters of a-z, 0-9 and -",
                i.id
            )));
        }
        if RESERVED_NAMES.contains(&i.id.as_str()) {
            return Err(SettingsError::Invalid(format!("reader name '{}' is reserved", i.id)));
        }
        // A receiver reads `saman-ssp1126` as "a physical SSP1126" and `sandbox` as the simulator:
        // a kind's name is only ever a reader of that kind.
        if crate::providers::KINDS.contains(&i.id.as_str()) && i.kind != i.id {
            return Err(SettingsError::Invalid(format!(
                "reader name '{}' is reserved for a {} reader",
                i.id, i.id
            )));
        }
        if !seen.insert(i.id.as_str()) {
            return Err(SettingsError::Invalid(format!("reader name '{}' is used more than once", i.id)));
        }
        if !crate::providers::KINDS.contains(&i.kind.as_str()) {
            return Err(SettingsError::Invalid(format!(
                "reader '{}' has unknown kind '{}' (known: {})",
                i.id,
                i.kind,
                crate::providers::KINDS.join(", ")
            )));
        }
    }
    let mut terminals: Vec<(String, &str)> = Vec::new();
    for i in &s.providers.instances {
        let Some(endpoint) = crate::providers::endpoint_of(&i.kind, &i.config) else { continue };
        if let Some((_, first)) = terminals.iter().find(|(e, _)| *e == endpoint) {
            return Err(SettingsError::Invalid(format!(
                "reader '{}' points at the same terminal as reader '{}' ({endpoint}); one terminal is one reader",
                i.id, first
            )));
        }
        terminals.push((endpoint, i.id.as_str()));
    }
    if s.providers.instance(&s.providers.active).is_none() {
        return Err(SettingsError::Invalid(format!(
            "providers.active '{}' is not a reader: make another reader active before removing it",
            s.providers.active
        )));
    }
    Ok(())
}

/// `a-z`, `0-9` and `-`, 1–32 characters: safe in a URL path, a file name and a log line.
pub fn valid_name(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn settings_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
        .join("settings.json")
}

/// The settings as they are on disk, for a process that must never write them — the
/// console, while `posd` owns the file. Lenient: a missing, unreadable or newer file reads
/// as what serde can make of it, else defaults; nothing is migrated, backed up or created.
pub fn peek(path: &std::path::Path) -> Settings {
    let Ok(raw) = std::fs::read(path) else { return Settings::default() };
    let Ok(mut doc) = serde_json::from_slice::<Value>(&raw) else { return Settings::default() };
    crate::migrate::strip(&mut doc);
    // In memory only: a 1.2 file read before `posd` migrates it shows the same readers.
    let _ = upgrade_body(&mut doc);
    serde_json::from_value(doc).unwrap_or_default()
}

pub struct SettingsStore {
    path: PathBuf,
    tx: watch::Sender<Settings>,
    status: std::sync::Mutex<FileStatus>,
    /// Why writes are refused, when the file belongs to a newer version — set at load, or
    /// later when a write finds a newer version migrated the file underneath this process.
    read_only: std::sync::Mutex<Option<String>>,
    migrations: Vec<MigrationRecord>,
}

impl SettingsStore {
    /// Load settings from disk (writing defaults on first run).
    pub fn load() -> Self {
        Self::at(settings_path())
    }

    /// Same, for an explicit path — the seam tests use so they never touch the
    /// real configuration file. Migrates under the migrate lock (spec §2.2); a newer
    /// file is read leniently and never written (§2.3).
    pub fn at(path: PathBuf) -> Self {
        let dir = path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let _lock = MigrateLock::acquire(&dir)
            .map_err(|e| tracing::warn!("cannot take the migrate lock in {} ({e})", dir.display()))
            .ok();
        let mut migrations = Vec::new();
        let (settings, status, read_only) = match read_and_upgrade(&path, SETTINGS_STEPS) {
            Loaded::Missing => {
                let s = Settings::default();
                let _ = persist(&path, &s);
                (s, FileStatus::Ok, None)
            }
            Loaded::Ready { doc, outcome } => match serde_json::from_value::<Settings>(doc) {
                Ok(s) => {
                    if let Outcome::Upgraded { from, to } = outcome {
                        match commit_upgrade(&path, from, &render(&s)) {
                            Ok(backup) => migrations.push(record(&path, from, to, Some(&backup))),
                            Err(e) => tracing::warn!("cannot write migrated settings ({e}); using them in memory"),
                        }
                    }
                    (s, FileStatus::Ok, None)
                }
                Err(e) => recovered(&path, &e.to_string()),
            },
            Loaded::Newer { doc, found, supported } => {
                let why = newer_message(&path, found, supported);
                tracing::warn!("{why}; settings are read-only this run");
                let s = serde_json::from_value::<Settings>(doc).unwrap_or_default();
                (s, FileStatus::ReadOnlyNewer, Some(why))
            }
            Loaded::Broken(e) => recovered(&path, &e),
        };
        let (tx, _) = watch::channel(settings);
        Self {
            path,
            tx,
            status: std::sync::Mutex::new(status),
            read_only: std::sync::Mutex::new(read_only),
            migrations,
        }
    }

    pub fn status(&self) -> FileStatus {
        *self.status.lock().expect("settings status")
    }

    /// From now on this file belongs to a newer version: refuse every write.
    fn mark_read_only(&self, found: u32) -> String {
        let why = newer_message(&self.path, found, SETTINGS_SCHEMA);
        tracing::warn!("{why}; settings are read-only from now on");
        *self.read_only.lock().expect("settings read-only") = Some(why.clone());
        *self.status.lock().expect("settings status") = FileStatus::ReadOnlyNewer;
        why
    }

    /// The migrations this store performed while loading.
    pub fn migrations(&self) -> Vec<MigrationRecord> {
        self.migrations.clone()
    }

    /// Refuse when the file belongs to a newer version — as loaded, or as it is on disk now.
    pub fn ensure_writable(&self) -> Result<(), SettingsError> {
        if let Some(why) = self.read_only.lock().expect("settings read-only").clone() {
            return Err(SettingsError::ReadOnly(why));
        }
        if let Some(found) = newer_on_disk(&self.path, SETTINGS_SCHEMA) {
            return Err(SettingsError::ReadOnly(self.mark_read_only(found)));
        }
        Ok(())
    }

    pub fn get(&self) -> Settings {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Settings> {
        self.tx.subscribe()
    }

    /// Apply a mutation, validate, persist, and broadcast. Returns the new settings.
    pub fn update(
        &self,
        mutate: impl FnOnce(&mut Settings),
    ) -> Result<Settings, SettingsError> {
        self.ensure_writable()?;
        let mut next = self.get();
        mutate(&mut next);
        validate(&next)?;
        // Check again under the lock a newer version would migrate under, then write.
        let dir = self.path.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let _lock = MigrateLock::acquire(&dir).ok();
        if let Some(found) = newer_on_disk(&self.path, SETTINGS_SCHEMA) {
            return Err(SettingsError::ReadOnly(self.mark_read_only(found)));
        }
        persist(&self.path, &next)?;
        self.tx.send_replace(next.clone());
        Ok(next)
    }
}

/// Today's unreadable-file behaviour: keep it as `.invalid`, run on defaults.
fn recovered(path: &std::path::Path, why: &str) -> (Settings, FileStatus, Option<String>) {
    tracing::warn!("settings file unreadable ({why}); keeping it as .invalid and using defaults");
    keep_invalid(path);
    (Settings::default(), FileStatus::Recovered, None)
}

fn render(s: &Settings) -> Vec<u8> {
    let mut doc = serde_json::to_value(s).expect("settings serialize");
    // For a rollback: 1.2 reads this file leniently as a newer one and knows only
    // `providers.configs`. Every reader named after its kind is written there too, so a
    // rolled-back 1.2 still finds its terminal's address — and computes the same fingerprint.
    // This version never reads it back (`instances` is the truth).
    let configs: serde_json::Map<String, Value> = s
        .providers
        .instances
        .iter()
        .filter(|i| i.id == i.kind)
        .map(|i| (i.id.clone(), i.config.clone()))
        .collect();
    doc["providers"]["configs"] = Value::Object(configs);
    stamp(&mut doc, SETTINGS_SCHEMA).expect("settings serialize to an object");
    serde_json::to_vec_pretty(&doc).expect("settings serialize")
}

/// Write-then-rename (with fsync) so a crash mid-write can't truncate the settings file.
fn persist(path: &PathBuf, s: &Settings) -> std::io::Result<()> {
    let meta = std::fs::metadata(path).ok();
    crate::fsutil::atomic_write(path, &render(s), meta.as_ref(), 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::{assert_contiguous, FileStatus, SCHEMA_KEY};

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("ledger-settings-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A settings file exactly as 0.1.0 wrote it: no schema key.
    const V0: &str = r#"{
      "server": { "host": "127.0.0.1", "port": 4999, "corsAllowedOrigins": [], "corsAllowAll": false },
      "app": { "minimizeToTrayOnClose": true, "startAtBoot": true, "startMinimized": false, "installPromptDismissed": true },
      "providers": { "active": "saman-ssp1126", "configs": { "saman-ssp1126": { "transport": "tcp", "host": "192.168.1.198", "port": 1197 } } }
    }"#;

    #[test]
    fn the_chain_is_contiguous() {
        assert_contiguous(SETTINGS_STEPS);
    }

    #[test]
    fn a_v0_file_is_migrated_with_every_value_kept_and_a_backup() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V0).unwrap();

        let store = SettingsStore::at(p.clone());
        let s = store.get();
        assert_eq!(s.server.port, 4999);
        assert!(s.app.start_at_boot);
        assert_eq!(s.providers.active, "saman-ssp1126");
        assert_eq!(s.providers.config_of("saman-ssp1126")["host"], "192.168.1.198");

        let on_disk: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(on_disk[SCHEMA_KEY], SETTINGS_SCHEMA);
        assert_eq!(std::fs::read_to_string(d.join("settings.json.v0.bak")).unwrap(), V0);
        let m = store.migrations();
        assert_eq!((m.len(), m[0].from, m[0].to), (1, 0, SETTINGS_SCHEMA));
        assert_eq!(store.status(), FileStatus::Ok);
    }

    /// 1.2's file: one configuration per provider kind.
    const V1: &str = r#"{
      "schemaVersion": 1,
      "server": { "host": "127.0.0.1", "port": 4373, "corsAllowedOrigins": ["https://landau.ir"], "corsAllowAll": false },
      "app": { "minimizeToTrayOnClose": true, "startAtBoot": false, "startMinimized": false, "installPromptDismissed": false },
      "providers": { "active": "saman-ssp1126", "configs": {
        "saman-ssp1126": { "transport": "tcp", "host": "192.168.1.198", "port": 1197 },
        "sandbox": { "failRate": 0 },
        "retired-kind": { "x": 1 }
      } }
    }"#;

    fn instance(id: &str, kind: &str, config: Value) -> ProviderInstance {
        ProviderInstance { id: id.into(), kind: kind.into(), config }
    }

    /// Every reader of a 1.2 install becomes an instance named after its kind, so every
    /// URL a caller used (`/providers/saman-ssp1126/…`, `/providers/active/…`) still answers.
    #[test]
    fn a_v1_file_becomes_instances_named_after_their_kinds() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V1).unwrap();

        let store = SettingsStore::at(p.clone());
        let s = store.get();
        assert_eq!(s.providers.active, "saman-ssp1126");
        assert_eq!(
            s.providers.instances,
            vec![
                instance("saman-ssp1126", "saman-ssp1126", serde_json::json!({ "transport": "tcp", "host": "192.168.1.198", "port": 1197 })),
                instance("sandbox", "sandbox", serde_json::json!({ "failRate": 0 })),
            ],
            "the retired kind is dropped, both built-in readers kept"
        );
        assert_eq!(std::fs::read_to_string(d.join("settings.json.v1.bak")).unwrap(), V1, "the backup keeps everything");
        let m = store.migrations();
        assert_eq!((m[0].from, m[0].to), (1, 2));
    }

    /// A reader never configured in 1.2 still answered at its URL; it does after the migration.
    #[test]
    fn a_v1_file_with_no_configs_keeps_both_built_in_readers() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, r#"{ "schemaVersion": 1, "providers": { "active": "sandbox" } }"#).unwrap();
        let s = SettingsStore::at(p).get();
        let ids: Vec<&str> = s.providers.instances.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["saman-ssp1126", "sandbox"]);
        assert_eq!(s.providers.config_of("saman-ssp1126"), Value::Null);
    }

    /// Migrate, save, load again: the same settings, nothing migrated twice.
    #[test]
    fn a_migrated_file_round_trips() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V1).unwrap();
        let first = SettingsStore::at(p.clone());
        let saved = first.update(|s| s.server.port = 4374).unwrap();
        let again = SettingsStore::at(p);
        assert_eq!(again.get(), saved);
        assert!(again.migrations().is_empty());
    }

    /// A fresh install has both built-in readers, the sandbox active.
    #[test]
    fn the_defaults_hold_both_built_in_readers() {
        let s = Settings::default();
        assert_eq!(s.providers.active, "sandbox");
        let ids: Vec<&str> = s.providers.instances.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["saman-ssp1126", "sandbox"]);
        assert!(validate(&s).is_ok());
    }

    fn with_instance(id: &str, kind: &str) -> Settings {
        let mut s = Settings::default();
        s.providers.instances.push(instance(id, kind, Value::Null));
        s
    }

    #[test]
    fn a_second_reader_of_one_kind_is_valid() {
        assert!(validate(&with_instance("counter", "saman-ssp1126")).is_ok());
    }

    #[test]
    fn a_duplicate_name_is_refused() {
        let e = validate(&with_instance("sandbox", "sandbox")).unwrap_err().to_string();
        assert!(e.contains("'sandbox'") && e.contains("more than once"), "{e}");
    }

    #[test]
    fn a_bad_name_is_refused() {
        for bad in ["", "Counter", "counter reader", "کانتر", "a_b", &"x".repeat(33)] {
            let e = validate(&with_instance(bad, "sandbox")).unwrap_err().to_string();
            assert!(e.contains("a-z, 0-9 and -"), "{bad:?}: {e}");
        }
        assert!(validate(&with_instance(&"x".repeat(32), "sandbox")).is_ok());
    }

    /// Review H-2: a receiver reads the name `saman-ssp1126` as "a physical SSP1126"; a sandbox
    /// may never carry it, nor a Saman the name `sandbox`.
    #[test]
    fn a_kinds_name_is_reserved_for_that_kind() {
        for (id, kind) in [("saman-ssp1126", "sandbox"), ("sandbox", "saman-ssp1126")] {
            let mut s = Settings::default();
            s.providers.instances.retain(|i| i.id != id);
            s.providers.instances.push(instance(id, kind, Value::Null));
            if id == "sandbox" {
                s.providers.active = "saman-ssp1126".into();
            }
            let e = validate(&s).unwrap_err().to_string();
            assert!(e.contains(&format!("'{id}'")) && e.contains("reserved for"), "{e}");
        }
    }

    fn saman(id: &str, config: Value) -> ProviderInstance {
        instance(id, "saman-ssp1126", config)
    }

    /// Review M-5: the shop's counter reader set by mistake to Landau's terminal would charge
    /// counter sales on Landau's terminal; one terminal is one reader.
    #[test]
    fn two_readers_on_one_terminal_are_refused() {
        let tcp = |host: &str, port: u16| serde_json::json!({ "transport": "tcp", "host": host, "port": port });
        let mut s = Settings::default();
        s.providers.set_config("saman-ssp1126", tcp("192.168.1.40", 1197));
        s.providers.instances.push(saman("counter", tcp("192.168.1.40", 1197)));
        let e = validate(&s).unwrap_err().to_string();
        assert!(e.contains("'counter'") && e.contains("'saman-ssp1126'") && e.contains("same terminal"), "{e}");

        s.providers.set_config("counter", tcp("192.168.1.50", 1197));
        assert!(validate(&s).is_ok(), "another address is another terminal");

        let serial = |p: &str| serde_json::json!({ "transport": "serial", "path": p });
        s.providers.set_config("saman-ssp1126", serial("COM3"));
        s.providers.set_config("counter", serial("com3"));
        assert!(validate(&s).is_err(), "Windows port names ignore case");

        let mut fresh = Settings::default();
        fresh.providers.instances.push(saman("counter", Value::Null));
        assert!(validate(&fresh).is_ok(), "two readers not yet configured share nothing");

        // Second review M-2: the console saves every field, an empty address included.
        let mut no_address = Settings::default();
        no_address.providers.set_config("saman-ssp1126", tcp(" ", 1197));
        no_address.providers.instances.push(saman("counter", tcp("", 1197)));
        no_address.providers.instances.push(saman("back", serial("")));
        no_address.providers.instances.push(saman("side", serial("  ")));
        assert!(validate(&no_address).is_ok(), "readers with no address yet point at no terminal");
    }

    /// Review M-2: a rollback to 1.2 reads this file leniently; it must still find the
    /// configuration of every reader named after its kind, or the active terminal goes dark.
    #[test]
    fn the_file_keeps_1_2s_configs_beside_the_readers() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V1).unwrap();
        let store = SettingsStore::at(p.clone());
        store
            .update(|s| s.providers.instances.push(saman("counter", serde_json::json!({ "host": "192.168.1.50" }))))
            .unwrap();
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();

        #[derive(serde::Deserialize)]
        struct V12 {
            active: String,
            configs: serde_json::Map<String, Value>,
        }
        let old: V12 = serde_json::from_value(on_disk["providers"].clone()).unwrap();
        assert_eq!(old.active, "saman-ssp1126");
        assert_eq!(old.configs["saman-ssp1126"]["host"], "192.168.1.198");
        assert!(old.configs.contains_key("sandbox") && !old.configs.contains_key("counter"));
        assert_eq!(SettingsStore::at(p).get(), store.get(), "and this version reads it back unchanged");
    }

    /// `/api/v1/providers/active` would shadow a reader of that name.
    #[test]
    fn the_name_active_is_reserved() {
        let e = validate(&with_instance("active", "sandbox")).unwrap_err().to_string();
        assert!(e.contains("reserved"), "{e}");
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let e = validate(&with_instance("counter", "ingenico")).unwrap_err().to_string();
        assert!(e.contains("'ingenico'"), "{e}");
    }

    #[test]
    fn removing_the_active_reader_is_refused_naming_it() {
        let mut s = Settings::default();
        s.providers.instances.retain(|i| i.id != "sandbox");
        let e = validate(&s).unwrap_err().to_string();
        assert!(e.contains("'sandbox'") && e.contains("active"), "{e}");
    }

    /// An older console or script PUTs `providers.configs`; it must not reset the readers.
    #[test]
    fn an_old_shaped_body_is_converted_not_reset() {
        let mut body: Value = serde_json::from_str(V1).unwrap();
        crate::migrate::strip(&mut body);
        upgrade_body(&mut body).unwrap();
        let s: Settings = serde_json::from_value(body).unwrap();
        assert_eq!(s.providers.config_of("saman-ssp1126")["port"], 1197);

        // A current body passes through untouched.
        let current = serde_json::to_value(with_instance("counter", "saman-ssp1126")).unwrap();
        let mut same = current.clone();
        upgrade_body(&mut same).unwrap();
        assert_eq!(same, current);
    }

    /// The console reads a 1.2 file before `posd` migrates it: it sees the same readers.
    #[test]
    fn peek_reads_a_v1_file_as_instances() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V1).unwrap();
        let s = peek(&p);
        assert_eq!(s.providers.config_of("saman-ssp1126")["host"], "192.168.1.198");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), V1, "still not written");
    }

    /// A crash after the backup but before the write: the next start migrates again and
    /// never overwrites the original backup.
    #[test]
    fn a_replayed_migration_keeps_the_first_backup() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(d.join("settings.json.v0.bak"), "the original").unwrap();
        std::fs::write(&p, V0).unwrap();
        let _ = SettingsStore::at(p.clone());
        assert_eq!(std::fs::read_to_string(d.join("settings.json.v0.bak")).unwrap(), "the original");
    }

    #[test]
    fn a_newer_file_is_read_and_never_written() {
        let d = dir();
        let p = d.join("settings.json");
        let newer = V0.replacen('{', r#"{ "schemaVersion": 9, "futureField": [1,2,3],"#, 1);
        std::fs::write(&p, &newer).unwrap();

        let store = SettingsStore::at(p.clone());
        assert_eq!(store.get().server.port, 4999, "known fields read leniently");
        assert_eq!(store.status(), FileStatus::ReadOnlyNewer);
        assert!(matches!(store.update(|s| s.server.port = 1), Err(SettingsError::ReadOnly(_))));
        assert!(matches!(store.ensure_writable(), Err(SettingsError::ReadOnly(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), newer, "byte-identical");
    }

    #[test]
    fn an_invalid_version_is_recovered_not_read_as_zero() {
        let d = dir();
        let p = d.join("settings.json");
        let bad = V0.replacen('{', r#"{ "schemaVersion": "1","#, 1);
        std::fs::write(&p, &bad).unwrap();
        let store = SettingsStore::at(p.clone());
        assert_eq!(store.status(), FileStatus::Recovered);
        assert_eq!(store.get(), Settings::default());
        assert_eq!(std::fs::read_to_string(d.join("settings.json.invalid")).unwrap(), bad);
    }

    #[test]
    fn every_write_carries_the_schema() {
        let d = dir();
        let p = d.join("settings.json");
        let store = SettingsStore::at(p.clone());
        store.update(|s| s.server.port = 5000).unwrap();
        let on_disk: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(on_disk[SCHEMA_KEY], SETTINGS_SCHEMA);
        assert_eq!(on_disk["server"]["port"], 5000);
    }

    /// A newer version may migrate the file after this process loaded it (a package
    /// upgrade while this copy runs in the tray): the next write must notice, not clobber.
    #[test]
    fn a_file_a_newer_version_migrated_after_load_is_never_overwritten() {
        let d = dir();
        let p = d.join("settings.json");
        let store = SettingsStore::at(p.clone());
        assert_eq!(store.status(), FileStatus::Ok);
        let newer = r#"{"schemaVersion":9,"server":{"port":4999}}"#;
        std::fs::write(&p, newer).unwrap();

        assert!(matches!(store.update(|s| s.server.port = 1), Err(SettingsError::ReadOnly(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), newer, "byte-identical");
        assert_eq!(store.status(), FileStatus::ReadOnlyNewer);
        assert!(matches!(store.ensure_writable(), Err(SettingsError::ReadOnly(_))));
    }

    /// The API body has no schema key, before or after.
    /// The console reads settings and never writes them: `posd` alone owns the file.
    #[test]
    fn peek_reads_without_writing() {
        let d = dir();
        let missing = d.join("none.json");
        assert_eq!(peek(&missing), Settings::default());
        assert!(!missing.exists(), "peek must not create the file");

        let p = d.join("settings.json");
        std::fs::write(&p, V0).unwrap();
        let s = peek(&p);
        assert_eq!(s.server.port, 4999);
        assert!(s.app.start_at_boot);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), V0, "no migration written");
        assert!(!d.join("settings.json.v0.bak").exists(), "no backup made");
    }

    #[test]
    fn peek_survives_garbage() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, b"{ not json").unwrap();
        assert_eq!(peek(&p), Settings::default());
        assert!(p.exists() && !d.join("settings.json.invalid").exists(), "left exactly as found");
    }

    #[test]
    fn the_schema_key_never_reaches_the_model() {
        let d = dir();
        let p = d.join("settings.json");
        std::fs::write(&p, V0).unwrap();
        let v = serde_json::to_value(SettingsStore::at(p).get()).unwrap();
        assert!(v.get(SCHEMA_KEY).is_none());
    }
}
