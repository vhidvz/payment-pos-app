//! What a receiver needs to judge this device's word: its lock posture, and a
//! fingerprint of the settings that decide where a payment goes.
//!
//! Every webhook event and every signed receipt carries both, so a server that
//! recorded the fingerprint when it accepted the device can tell — from any later
//! message — that the device is no longer configured the way it was accepted. That
//! includes a `settings.json` edited by hand while the app was not running: the
//! file is only read at start-up, so no event fires for the edit itself, but the
//! very next message carries a different fingerprint.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::security::AuthState;
use crate::settings::Settings;

/// The settings a fingerprint covers: where the API listens, which browser origins
/// may call it, which terminal is active and how it is reached.
///
/// Shell behaviour (tray, start-at-boot, the install prompt) is left out on
/// purpose: it changes nothing a payment depends on, and a fingerprint that moved
/// with it would raise alarms nobody can act on.
pub fn security_view(s: &Settings) -> Value {
    security_view_of(s, &s.providers.active)
}

/// What one reader's fingerprint covers: the server settings every reader shares, and that
/// reader's name and configuration — nothing of any other reader, so the shop adding,
/// changing or removing its own reader never moves the fingerprint of the one a receiver
/// accepted.
///
/// The reader sits under `provider.active`, the key 1.2 used for the one reader it had: a
/// migrated install's active reader keeps exactly its 1.2 fingerprint, so no receiver
/// revokes it on upgrade. The kind joins the view only when it differs from the name —
/// never for a migrated reader, which is named after its kind; always for a reader added
/// later; and so also for one re-created under a kind's name as another kind.
pub fn security_view_of(s: &Settings, reader: &str) -> Value {
    let mut origins = s.server.cors_allowed_origins.clone();
    origins.sort();
    origins.dedup();
    let mut provider = json!({ "active": reader, "config": s.providers.config_of(reader) });
    if let Some(i) = s.providers.instance(reader) {
        if i.kind != i.id {
            provider["kind"] = json!(i.kind);
        }
    }
    json!({
        "server": {
            "host": s.server.host,
            "port": s.server.port,
            "corsAllowAll": s.server.cors_allow_all,
            "corsAllowedOrigins": origins,
        },
        "provider": provider,
    })
}

/// The device's fingerprint: the active reader's ([`digest_of`]).
pub fn security_digest(s: &Settings) -> String {
    digest_of(s, &s.providers.active)
}

/// `sha256:<hex>` over the canonical form of [`security_view_of`] the reader.
pub fn digest_of(s: &Settings, reader: &str) -> String {
    let canonical = canonical_json(&security_view_of(s, reader));
    format!("sha256:{}", hex(&Sha256::digest(canonical.as_bytes())))
}

/// Every reader's own fingerprint, by name.
pub fn instance_digests(s: &Settings) -> BTreeMap<String, String> {
    s.providers.instances.iter().map(|i| (i.id.clone(), digest_of(s, &i.id))).collect()
}

/// JSON with every object's keys sorted, recursively.
///
/// Not `serde_json::to_string`: a dependency in this tree enables serde_json's
/// `preserve_order`, so maps keep insertion order and the same settings could
/// serialize two ways — a fingerprint that changed with nothing changed.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => other.to_string(),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The settings as a change is described: readers keyed by name rather than listed, so a
/// change names the reader (`providers.instances.counter.config.host`) instead of "the list".
pub fn diff_view(s: &Settings) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    let keyed: Map<String, Value> = s
        .providers
        .instances
        .iter()
        .map(|i| (i.id.clone(), serde_json::to_value(i).unwrap_or(Value::Null)))
        .collect();
    if let Some(p) = v.get_mut("providers") {
        p["instances"] = Value::Object(keyed);
    }
    v
}

/// The dotted paths at which two settings documents differ — names only, never
/// values: an event announces *that* the terminal address changed, not the address.
pub fn changed_paths(before: &Value, after: &Value) -> Vec<String> {
    let mut out = Vec::new();
    diff(before, after, String::new(), &mut out);
    out.sort();
    out
}

fn diff(a: &Value, b: &Value, path: String, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                diff(
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                    child,
                    out,
                );
            }
        }
        _ if a != b => out.push(path),
        _ => {}
    }
}

/// The device's security posture at one moment.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Posture {
    /// An application password is set.
    pub password_set: bool,
    /// Protected changes can be made right now without a password: either no
    /// password is set, or a session is unlocked. A receiver that trusts this
    /// device's word should want `passwordSet && !unlocked`.
    pub unlocked: bool,
    pub auto_lock_minutes: u32,
    /// The active reader's fingerprint — see [`security_digest`].
    pub security_digest: String,
    pub active_provider: String,
    /// Every reader's own fingerprint, by name. A receiver that accepted one reader of
    /// several — by name, not as "the active one" — checks the entry under that name.
    pub instance_digests: BTreeMap<String, String>,
}

impl Posture {
    /// Whether nothing that one reader's receipt vouches for moved between two readings: the
    /// lock, and that reader's own fingerprint — and the device fingerprint too while it is the
    /// active reader. Another reader added, changed or removed meanwhile is not a change for
    /// this one (Q-1), so the shop editing its own reader never marks a sale on another.
    pub fn same_for(&self, other: &Posture, reader: &str) -> bool {
        self.password_set == other.password_set
            && self.unlocked == other.unlocked
            && self.auto_lock_minutes == other.auto_lock_minutes
            && self.instance_digests.get(reader) == other.instance_digests.get(reader)
            // Becoming the active reader mid-sale is a change as much as ceasing to be it.
            && (self.active_provider == reader) == (other.active_provider == reader)
            && (self.active_provider != reader || self.security_digest == other.security_digest)
    }
}

pub fn posture(auth: &AuthState, settings: &Settings) -> Posture {
    let admin = auth.admin();
    Posture {
        password_set: admin.password_hash.is_some(),
        unlocked: auth.any_unlocked(),
        auto_lock_minutes: admin.auto_lock_minutes,
        security_digest: security_digest(settings),
        active_provider: settings.providers.active.clone(),
        instance_digests: instance_digests(settings),
    }
}

/// The scalar fields of a JSON object, nested objects flattened one level as
/// `parent.child` — the shape a signed receipt records of a request and a result,
/// whatever provider produced them.
pub fn scalars(v: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    if let Value::Object(map) = v {
        for (k, val) in map {
            match val {
                Value::Object(inner) => {
                    for (ik, iv) in inner {
                        if !iv.is_object() && !iv.is_array() {
                            out.insert(format!("{k}.{ik}"), iv.clone());
                        }
                    }
                }
                Value::Array(_) => {}
                other => {
                    out.insert(k.clone(), other.clone());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.providers.active = "sandbox".into();
        s.providers.set_config("sandbox", json!({ "failRate": 0, "terminalId": "SBX00001" }));
        s
    }

    #[test]
    fn the_digest_is_stable_and_ignores_key_order() {
        let a = settings();
        let mut b = settings();
        // Same config, keys inserted the other way round.
        b.providers.set_config("sandbox", json!({ "terminalId": "SBX00001", "failRate": 0 }));
        assert_eq!(security_digest(&a), security_digest(&b));
        assert!(security_digest(&a).starts_with("sha256:"));
    }

    #[test]
    fn the_digest_moves_with_what_a_payment_depends_on() {
        let base = security_digest(&settings());
        let mut cors = settings();
        cors.server.cors_allow_all = true;
        let mut terminal = settings();
        terminal.providers.set_config("sandbox", json!({ "failRate": 0, "terminalId": "OTHER" }));
        let mut port = settings();
        port.server.port = 9999;
        assert_ne!(base, security_digest(&cors));
        assert_ne!(base, security_digest(&terminal));
        assert_ne!(base, security_digest(&port));
    }

    fn add(s: &mut Settings, id: &str, kind: &str, config: Value) {
        s.providers.instances.push(crate::settings::ProviderInstance { id: id.into(), kind: kind.into(), config });
    }

    /// 1.2's view, written out literally: a migrated install must keep this exact digest,
    /// or every receiver that recorded it would revoke the device on upgrade.
    #[test]
    fn a_migrated_install_keeps_its_1_2_digest() {
        // Through the real migration: a 1.2 file on disk, loaded by the store.
        let d = std::env::temp_dir().join(format!("ledger-posture-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("settings.json");
        std::fs::write(&p, r#"{ "schemaVersion": 1,
            "server": { "host": "127.0.0.1", "port": 4373, "corsAllowedOrigins": ["https://landau.ir", "http://a.test"], "corsAllowAll": false },
            "providers": { "active": "saman-ssp1126", "configs": {
              "saman-ssp1126": { "transport": "tcp", "host": "192.168.1.198", "port": 1197 },
              "sandbox": { "failRate": 0 } } } }"#).unwrap();
        let s = crate::settings::SettingsStore::at(p).get();
        // 1.2's view, written out literally.
        let v1 = json!({
            "server": { "host": "127.0.0.1", "port": 4373, "corsAllowAll": false, "corsAllowedOrigins": ["http://a.test", "https://landau.ir"] },
            "provider": { "active": "saman-ssp1126", "config": { "transport": "tcp", "host": "192.168.1.198", "port": 1197 } },
        });
        let want = format!("sha256:{}", hex(&Sha256::digest(canonical_json(&v1).as_bytes())));
        assert_eq!(security_digest(&s), want);
    }

    /// Review L-4 / Q-1: the shop editing its own reader during a sale on Landau's reader must
    /// not mark Landau's receipt as taken on a moved device.
    #[test]
    fn a_change_to_another_reader_is_not_a_change_for_this_one() {
        let posture_of = |s: &Settings| Posture {
            password_set: true,
            unlocked: false,
            auto_lock_minutes: 15,
            security_digest: security_digest(s),
            active_provider: s.providers.active.clone(),
            instance_digests: instance_digests(s),
        };
        let base = settings();
        let mut other = settings();
        add(&mut other, "counter", "saman-ssp1126", json!({ "host": "192.168.1.50" }));
        let mut own = settings();
        own.providers.set_config("sandbox", json!({ "failRate": 1 }));
        let mut locked_open = posture_of(&base);
        locked_open.unlocked = true;

        assert!(posture_of(&base).same_for(&posture_of(&other), "sandbox"), "another reader added");
        assert!(!posture_of(&base).same_for(&posture_of(&own), "sandbox"), "its own config changed");
        assert!(!posture_of(&base).same_for(&locked_open, "sandbox"), "the lock opened");
        assert!(!posture_of(&base).same_for(&posture_of(&other), "counter"), "a reader that appeared mid-sale");

        // Second review M-1: a reader made active mid-sale has moved too, not only one made inactive.
        let mut saman_active = settings();
        saman_active.providers.active = "saman-ssp1126".into();
        assert!(!posture_of(&saman_active).same_for(&posture_of(&base), "sandbox"), "sandbox became active");
        assert!(!posture_of(&base).same_for(&posture_of(&saman_active), "sandbox"), "sandbox stopped being active");
    }

    /// Q-1: the shop adding, changing or removing its own reader never moves the fingerprint
    /// of the reader a receiver accepted.
    #[test]
    fn another_reader_never_moves_the_active_digest() {
        let base = settings();
        let mut added = settings();
        add(&mut added, "counter", "saman-ssp1126", json!({ "host": "192.168.1.50" }));
        let mut changed = added.clone();
        changed.providers.set_config("counter", json!({ "host": "192.168.1.51" }));
        assert_eq!(security_digest(&base), security_digest(&added));
        assert_eq!(security_digest(&base), security_digest(&changed));
        assert_ne!(digest_of(&added, "counter"), digest_of(&changed, "counter"), "the counter's own digest moves");
    }

    #[test]
    fn every_reader_has_its_own_digest() {
        let mut s = settings();
        add(&mut s, "counter", "sandbox", json!({ "failRate": 0, "terminalId": "SBX00001" }));
        let all = instance_digests(&s);
        assert_eq!(all.keys().collect::<Vec<_>>(), ["counter", "saman-ssp1126", "sandbox"]);
        assert_eq!(all["sandbox"], security_digest(&s), "the active reader's is the device digest");
        assert_ne!(all["counter"], all["sandbox"], "same config, different reader");
    }

    /// A reader removed and re-added under a kind's name as another kind is not the same reader.
    #[test]
    fn a_reader_recreated_as_another_kind_moves_its_digest() {
        let s = settings();
        let mut swapped = settings();
        swapped.providers.instances.retain(|i| i.id != "sandbox");
        add(&mut swapped, "sandbox", "saman-ssp1126", json!({ "failRate": 0, "terminalId": "SBX00001" }));
        assert_ne!(digest_of(&s, "sandbox"), digest_of(&swapped, "sandbox"));
    }

    #[test]
    fn the_digest_ignores_shell_behaviour_and_origin_order() {
        let base = security_digest(&settings());
        let mut shell = settings();
        shell.app.start_at_boot = !shell.app.start_at_boot;
        let mut reordered = settings();
        reordered.server.cors_allowed_origins.reverse();
        assert_eq!(base, security_digest(&shell));
        assert_eq!(base, security_digest(&reordered));
    }

    #[test]
    fn changed_paths_names_the_leaves_and_never_the_values() {
        let a = diff_view(&settings());
        let mut s = settings();
        s.server.cors_allow_all = true;
        s.providers.set_config("sandbox", json!({ "failRate": 1, "terminalId": "SBX00001" }));
        let b = diff_view(&s);
        assert_eq!(
            changed_paths(&a, &b),
            vec![
                "providers.instances.sandbox.config.failRate".to_string(),
                "server.corsAllowAll".to_string()
            ]
        );
        assert!(changed_paths(&a, &a).is_empty());
    }

    /// A reader added or removed is named, not reported as "the list changed".
    #[test]
    fn changed_paths_name_the_reader_added() {
        let a = diff_view(&settings());
        let mut s = settings();
        s.providers.instances.push(crate::settings::ProviderInstance {
            id: "counter".into(),
            kind: "saman-ssp1126".into(),
            config: json!({ "host": "192.168.1.50" }),
        });
        assert_eq!(changed_paths(&a, &diff_view(&s)), vec!["providers.instances.counter".to_string()]);
    }

    #[test]
    fn scalars_flatten_one_level_and_drop_collections() {
        let v = json!({ "ok": true, "rrn": "1", "result": { "responseCode": "00", "deep": { "x": 1 } }, "list": [1] });
        let s = scalars(&v);
        assert_eq!(s.get("ok"), Some(&json!(true)));
        assert_eq!(s.get("rrn"), Some(&json!("1")));
        assert_eq!(s.get("result.responseCode"), Some(&json!("00")));
        assert!(!s.contains_key("result.deep") && !s.contains_key("list"));
    }

    #[test]
    fn canonical_json_sorts_keys_recursively() {
        assert_eq!(
            canonical_json(&json!({ "b": 1, "a": { "d": 2, "c": [ { "f": 1, "e": 2 } ] } })),
            r#"{"a":{"c":[{"e":2,"f":1}],"d":2},"b":1}"#
        );
    }
}
