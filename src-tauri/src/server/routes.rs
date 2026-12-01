//! REST API routes + OpenAPI document.
//!
//! Everything is generated from the provider abstraction: provider metadata,
//! function catalogs, parameter specs and invocation all flow through the
//! generic `Provider` trait — no provider-specific route exists.

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use utoipa::{OpenApi, ToSchema};
use utoipa_swagger_ui::SwaggerUi;

use crate::activity::ActivityEntry;
use crate::events::{self, types as event_types, DeliveryRecord, SubscriptionView};
use crate::providers::{
    FunctionSpec, LinkState, LinkStatus, Provider, ProviderError, ProviderMetadata, ProviderStatus,
};
use crate::security::UnlockError;
use crate::settings::Settings;

use super::{AppState, ServerStatus};

// ------------------------------------------------------------------- errors

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable message.
    pub error: String,
}

pub struct ApiFailure(StatusCode, ApiError);

impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

fn fail(status: StatusCode, code: &str, msg: impl Into<String>) -> ApiFailure {
    ApiFailure(
        status,
        ApiError {
            code: code.into(),
            error: msg.into(),
        },
    )
}

fn provider_error(e: ProviderError) -> ApiFailure {
    match &e {
        ProviderError::UnknownFunction(_) => fail(StatusCode::NOT_FOUND, "unknown_function", e.to_string()),
        ProviderError::InvalidParams(_) => fail(StatusCode::BAD_REQUEST, "invalid_params", e.to_string()),
        ProviderError::Busy => fail(StatusCode::CONFLICT, "busy", e.to_string()),
        ProviderError::NotConfigured(_) => {
            fail(StatusCode::PRECONDITION_FAILED, "not_configured", e.to_string())
        }
        ProviderError::Execution(_) => fail(StatusCode::BAD_GATEWAY, "execution_failed", e.to_string()),
        ProviderError::Unreachable(_) => fail(StatusCode::SERVICE_UNAVAILABLE, "terminal_unreachable", e.to_string()),
    }
}

fn settings_failure(e: crate::settings::SettingsError) -> ApiFailure {
    match e {
        crate::settings::SettingsError::ReadOnly(why) => {
            fail(StatusCode::CONFLICT, "settings_read_only", why)
        }
        other => fail(StatusCode::BAD_REQUEST, "invalid_settings", other.to_string()),
    }
}

// ---------------------------------------------------------------- auth gate

/// Reads the bearer token, if the caller presented one.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    Some(raw.strip_prefix("Bearer ")?.trim().to_string())
}

/// Present on a handler only when the caller may change things.
///
/// An extractor rather than a middleware layer, because protected and open routes
/// share paths — `GET /api/v1/settings` is open, `PUT` is not — so a path-scoped
/// layer would not fit. Declare it before any body-consuming extractor.
pub struct Unlocked;

impl FromRequestParts<AppState> for Unlocked {
    type Rejection = ApiFailure;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if state.auth.is_unlocked(bearer_token(&parts.headers).as_deref()) {
            Ok(Unlocked)
        } else {
            Err(fail(
                StatusCode::UNAUTHORIZED,
                "locked",
                "this application is locked",
            ))
        }
    }
}

fn provider_or_404(
    state: &AppState,
    id: &str,
) -> Result<std::sync::Arc<dyn Provider>, ApiFailure> {
    state
        .registry
        .get(id)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "unknown_provider", format!("unknown provider '{id}'")))
}

fn active_provider(state: &AppState) -> Result<std::sync::Arc<dyn Provider>, ApiFailure> {
    let active = state.settings.get().providers.active;
    provider_or_404(state, &active)
}

// ---------------------------------------------------------------- responses

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    /// `posd` — the one process that serves this API. A prober checks it before trusting
    /// `version`.
    pub process: String,
    pub uptime_secs: u64,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub active_provider: String,
    pub server: ServerStatus,
    pub docs_path: String,
    pub openapi_path: String,
    pub settings_file: String,
    /// How each data file stands this run (spec §6).
    pub data: DataStatus,
    /// Migrations this process performed while starting.
    pub migrations: Vec<crate::migrate::MigrationRecord>,
    /// The "updated" notice not yet acknowledged, if any.
    pub notice: Option<crate::runstate::NoticeView>,
    /// Every kind a reader can be added as (`POST /api/v1/providers`), whatever readers exist.
    pub reader_kinds: Vec<ReaderKind>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReaderKind {
    pub kind: String,
    /// What its readers call themselves (`metadata.name`).
    pub name: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DataStatus {
    pub settings: crate::migrate::FileStatus,
    pub admin: crate::migrate::FileStatus,
    pub outbox: crate::migrate::FileStatus,
    pub state: crate::migrate::FileStatus,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummary {
    #[serde(flatten)]
    pub metadata: ProviderMetadata,
    pub active: bool,
    pub status: ProviderStatus,
    pub function_count: usize,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDetail {
    pub metadata: ProviderMetadata,
    pub active: bool,
    pub status: ProviderStatus,
    /// JSON Schema for this provider's configuration object.
    #[schema(value_type = Object)]
    pub config_schema: Value,
    /// Current configuration.
    #[schema(value_type = Object)]
    pub config: Value,
    pub functions: Vec<FunctionSpec>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetActiveRequest {
    /// Provider id to make active.
    pub id: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdateResponse {
    pub settings: Settings,
    /// True when the HTTP server is rebinding because server settings changed —
    /// the API may briefly drop and come back on the new host/port.
    pub server_restarting: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    /// Whether an administrator has set an application password.
    pub password_set: bool,
    /// Whether *this caller* is currently locked out of changes.
    pub locked: bool,
    /// Idle minutes before an unlocked session re-locks. 0 disables expiry.
    pub auto_lock_minutes: u32,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnlockRequest {
    pub password: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnlockResponse {
    /// Present this as `Authorization: Bearer <token>` on protected routes.
    pub token: String,
    pub auto_lock_minutes: u32,
}

#[derive(Deserialize)]
pub struct ActivityQuery {
    pub limit: Option<usize>,
}

// ----------------------------------------------------------------- handlers

#[utoipa::path(get, path = "/api/v1/health", tag = "system",
    responses((status = 200, description = "Service is up", body = HealthResponse)))]
async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        process: crate::version::process_name().into(),
        uptime_secs: state.started_at.elapsed().as_secs(),
    })
}

#[utoipa::path(get, path = "/api/v1/system", tag = "system",
    responses((status = 200, description = "Runtime information", body = SystemInfo)))]
async fn system(State(state): State<AppState>) -> Json<SystemInfo> {
    let settings = state.settings.get();
    Json(SystemInfo {
        name: "Ledger POS".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        platform: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        active_provider: settings.providers.active,
        server: state.status(),
        docs_path: "/docs".into(),
        openapi_path: "/api-docs/openapi.json".into(),
        settings_file: crate::settings::settings_path().display().to_string(),
        data: DataStatus {
            settings: state.settings.status(),
            admin: if state.auth.admin_file_newer().is_some() {
                crate::migrate::FileStatus::FailClosed
            } else {
                crate::migrate::FileStatus::Ok
            },
            outbox: state.events.outbox_status(),
            state: state.run_state.status(),
        },
        migrations: {
            let mut m = state.settings.migrations();
            m.extend(state.events.migrations());
            m
        },
        notice: state.run_state.notice(),
        reader_kinds: crate::providers::kinds()
            .into_iter()
            .map(|(kind, name)| ReaderKind { kind: kind.into(), name })
            .collect(),
    })
}

#[utoipa::path(get, path = "/api/v1/settings", tag = "settings",
    responses((status = 200, description = "Current settings", body = Settings)))]
async fn get_settings(State(state): State<AppState>) -> Json<Settings> {
    Json(state.settings.get())
}

#[utoipa::path(put, path = "/api/v1/settings", tag = "settings",
    request_body = Settings,
    responses(
        (status = 200, description = "Settings updated", body = SettingsUpdateResponse),
        (status = 400, description = "Validation failed", body = ApiError),
        (status = 409, description = "The settings file belongs to a newer version", body = ApiError)))]
async fn put_settings(
    State(state): State<AppState>,
    _: Unlocked,
    Json(raw): Json<Value>,
) -> Result<Json<SettingsUpdateResponse>, ApiFailure> {
    let _edit = state.registry.edit().await;
    let body = settings_body(raw, &state.settings.get())?;
    // Before any reader sees the new config, so the live readers and the file can
    // never diverge when the file is read-only.
    state.settings.ensure_writable().map_err(settings_failure)?;
    crate::settings::validate(&body).map_err(settings_failure)?;
    let readers = plan_readers(&state, &body.providers.instances).await?;
    let before = state.settings.get();
    let next = match state.settings.update(|s| *s = body) {
        Ok(next) => next,
        // The file was not written (a full disk, a folder it cannot write, a newer version's
        // file): the live readers must not stay on a configuration no fingerprint shows.
        Err(e) => {
            readers.undo().await;
            return Err(settings_failure(e));
        }
    };
    readers.apply(&state);
    let server_restarting = before.server != next.server;
    Ok(Json(SettingsUpdateResponse {
        settings: next,
        server_restarting,
    }))
}

/// A settings body read against the settings there are, so a caller that does not send the
/// readers — an older console or script, or one that sets only the active reader — never
/// deletes one:
/// - no `providers` at all: the readers and the active one stay as they are;
/// - `providers` without `instances` (1.2's `configs`, or `active` alone): the readers stay;
///   `active` is taken if given, and each `configs` entry changes the configuration of the
///   reader of that name, if there is one;
/// - a reader whose `config` is `null`: it keeps the one it has, in the file as well as live.
///
/// A body that does send `instances` replaces the list — this is "replace all settings" — so a
/// script doing GET then PUT while someone adds a reader removes it; read fresh before writing.
fn settings_body(mut raw: Value, current: &Settings) -> Result<Settings, ApiFailure> {
    let bad = |e: String| fail(StatusCode::BAD_REQUEST, "invalid_settings", format!("invalid settings: {e}"));
    let providers = raw.as_object_mut().and_then(|o| o.remove("providers"));
    let mut body: Settings = serde_json::from_value(raw).map_err(|e| bad(e.to_string()))?;
    body.providers = match providers {
        None => current.providers.clone(),
        Some(p) if p.get("instances").is_none() => {
            let mut kept = current.providers.clone();
            if let Some(active) = p.get("active").and_then(Value::as_str) {
                kept.active = active.to_string();
            }
            for (id, config) in p["configs"].as_object().into_iter().flatten() {
                kept.set_config(id, config.clone());
            }
            kept
        }
        Some(p) => serde_json::from_value(p).map_err(|e| bad(e.to_string()))?,
    };
    for inst in &mut body.providers.instances {
        if inst.config.is_null() {
            inst.config = current.providers.config_of(&inst.id);
        }
    }
    Ok(body)
}

fn reader_failure(id: &str, e: ProviderError) -> ApiFailure {
    let f = provider_error(e);
    ApiFailure(f.0, ApiError { code: f.1.code, error: format!("provider '{id}': {}", f.1.error) })
}

/// What a settings write does to the live readers once the file is saved.
struct ReaderChanges {
    add: Vec<std::sync::Arc<dyn Provider>>,
    remove: Vec<String>,
    /// Live readers already given their new configuration, each with the one it had.
    applied: Vec<(std::sync::Arc<dyn Provider>, Value)>,
}

/// Give each live reader back the configuration it had, newest change first. A reader that
/// cannot take it back is logged: it stays on the new configuration until the next restart
/// reads the file.
async fn put_back(applied: &[(std::sync::Arc<dyn Provider>, Value)]) {
    for (reader, old) in applied.iter().rev() {
        if let Err(e) = reader.set_config(old.clone()).await {
            tracing::error!("reader '{}' could not be put back after a refused write: {e}", reader.id());
        }
    }
}

impl ReaderChanges {
    /// The save failed after the live readers were changed: they go back to what the file says.
    async fn undo(&self) {
        put_back(&self.applied).await;
    }

    fn apply(self, state: &AppState) {
        for id in &self.remove {
            state.registry.remove(id);
        }
        for reader in self.add {
            if let Err(e) = state.registry.insert(reader) {
                tracing::error!("settings saved but a reader was not added: {e}");
            }
        }
    }
}

/// Check every reader a settings document names against the live ones, before anything is
/// saved: new readers are built and configured off to the side, every changed configuration
/// is first tried on a scratch reader of its kind, a reader may not change its kind, and a
/// reader in a sale may not be removed. Only then are the changed configurations applied to
/// the live readers — and if one of those still fails (a reader that started a sale in the
/// meantime answers busy), the ones already applied are put back. A live reader must never
/// stay repointed by a write that was refused: the fingerprint is computed from the file, so
/// nothing would show it. A `null` configuration leaves a reader as it is, as a reader with
/// no entry did in 1.2.
async fn plan_readers(
    state: &AppState,
    wanted: &[crate::settings::ProviderInstance],
) -> Result<ReaderChanges, ApiFailure> {
    let mut add = Vec::new();
    let mut changed = Vec::new();
    for inst in wanted {
        match state.registry.get(&inst.id) {
            Some(live) if live.kind() != inst.kind => {
                return Err(fail(
                    StatusCode::BAD_REQUEST,
                    "kind_fixed",
                    format!(
                        "reader '{}' is a {}; a reader's kind cannot change — remove it and add a new one",
                        inst.id,
                        live.kind()
                    ),
                ))
            }
            Some(live) => {
                let was = live.get_config().await;
                if !inst.config.is_null() && was != inst.config {
                    let scratch = crate::providers::build(&inst.id, &inst.kind, Value::Null).ok_or_else(|| {
                        fail(StatusCode::BAD_REQUEST, "invalid_settings", format!("unknown kind '{}'", inst.kind))
                    })?;
                    scratch.set_config(inst.config.clone()).await.map_err(|e| reader_failure(&inst.id, e))?;
                    changed.push((live, inst, was));
                }
            }
            None => {
                let reader = crate::providers::build(&inst.id, &inst.kind, Value::Null).ok_or_else(|| {
                    fail(StatusCode::BAD_REQUEST, "invalid_settings", format!("unknown kind '{}'", inst.kind))
                })?;
                if !inst.config.is_null() {
                    reader.set_config(inst.config.clone()).await.map_err(|e| reader_failure(&inst.id, e))?;
                }
                add.push(reader);
            }
        }
    }
    let mut remove = Vec::new();
    for live in state.registry.all() {
        if wanted.iter().all(|i| i.id != live.id()) {
            if in_use(&live).await {
                return Err(busy_reader(live.id()));
            }
            remove.push(live.id().to_string());
        }
    }
    let mut applied: Vec<(std::sync::Arc<dyn Provider>, Value)> = Vec::new();
    for (live, inst, was) in changed {
        if let Err(e) = live.set_config(inst.config.clone()).await {
            put_back(&applied).await;
            return Err(reader_failure(&inst.id, e));
        }
        applied.push((live, was));
    }
    Ok(ReaderChanges { add, remove, applied })
}

/// A reader may not go while it is transacting, or while it holds a card-first sale open
/// between its two requests (`posStarterPurchaseInit`, then `…Fin`): dropping it would cut
/// that sale off with the card already read.
async fn in_use(reader: &std::sync::Arc<dyn Provider>) -> bool {
    let s = reader.status().await;
    s.busy || s.session_open
}

fn busy_reader(id: &str) -> ApiFailure {
    fail(
        StatusCode::CONFLICT,
        "busy",
        format!("reader '{id}' is in the middle of a sale; remove it when the sale has finished or been cancelled"),
    )
}

#[utoipa::path(get, path = "/api/v1/auth/status", tag = "security",
    responses((status = 200, description = "Whether a password is set and whether this caller is locked", body = AuthStatus)))]
async fn auth_status(State(state): State<AppState>, headers: HeaderMap) -> Json<AuthStatus> {
    let admin = state.auth.admin();
    let unlocked = state.auth.is_unlocked(bearer_token(&headers).as_deref());
    Json(AuthStatus {
        password_set: admin.password_hash.is_some(),
        locked: !unlocked,
        auto_lock_minutes: admin.auto_lock_minutes,
    })
}

#[utoipa::path(post, path = "/api/v1/auth/unlock", tag = "security",
    request_body = UnlockRequest,
    responses(
        (status = 200, description = "Unlocked; use the token on protected routes", body = UnlockResponse),
        (status = 401, description = "Incorrect password", body = ApiError),
        (status = 412, description = "No password is set, so there is nothing to unlock", body = ApiError)))]
async fn auth_unlock(
    State(state): State<AppState>,
    Json(body): Json<UnlockRequest>,
) -> Result<Json<UnlockResponse>, ApiFailure> {
    match state.auth.unlock(&body.password).await {
        Ok(token) => {
            // After the session exists, so the event's posture already reads `unlocked`.
            state.events.emit(&state, event_types::SECURITY_UNLOCKED, json!({}));
            Ok(Json(UnlockResponse {
                token,
                auto_lock_minutes: state.auth.admin().auto_lock_minutes,
            }))
        }
        Err(UnlockError::NoPasswordSet) => Err(fail(
            StatusCode::PRECONDITION_FAILED,
            "no_password_set",
            "no application password is set; nothing to unlock",
        )),
        Err(UnlockError::AdminFileNewer(found)) => Err(fail(
            StatusCode::CONFLICT,
            "admin_file_newer",
            format!(
                "the administrator file was written by a newer Ledger POS (schema {found}); \
                 the console stays locked — open that version"
            ),
        )),
        Err(UnlockError::InvalidPassword) => Err(fail(
            StatusCode::UNAUTHORIZED,
            "invalid_password",
            "incorrect password",
        )),
    }
}

#[utoipa::path(post, path = "/api/v1/auth/lock", tag = "security",
    responses((status = 200, description = "The presented token is revoked", body = Object)))]
async fn auth_lock(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    if let Some(token) = bearer_token(&headers) {
        // Only a session that existed is news; a stale token locking nothing is not.
        if state.auth.lock(&token) {
            state.events.emit(&state, event_types::SECURITY_LOCKED, json!({}));
        }
    }
    Json(json!({ "ok": true }))
}

#[utoipa::path(get, path = "/api/v1/activity", tag = "system",
    params(("limit" = Option<usize>, Query, description = "Max entries (default 50, max 200)")),
    responses((status = 200, description = "Recent invocations, newest first", body = [ActivityEntry])))]
async fn activity(
    State(state): State<AppState>,
    Query(q): Query<ActivityQuery>,
) -> Json<Vec<ActivityEntry>> {
    let limit = q.limit.unwrap_or(50).min(200);
    Json(state.activity.list(limit))
}

async fn provider_summary(state: &AppState, p: &std::sync::Arc<dyn Provider>) -> ProviderSummary {
    let active_id = state.settings.get().providers.active;
    ProviderSummary {
        metadata: p.metadata(),
        active: p.id() == active_id,
        status: p.status().await,
        function_count: p.functions().len(),
    }
}

#[utoipa::path(get, path = "/api/v1/providers", tag = "providers",
    responses((status = 200, description = "Installed providers", body = [ProviderSummary])))]
async fn list_providers(State(state): State<AppState>) -> Json<Vec<ProviderSummary>> {
    let mut out = Vec::new();
    for p in state.registry.all() {
        out.push(provider_summary(&state, &p).await);
    }
    Json(out)
}

async fn provider_detail_of(
    state: &AppState,
    p: std::sync::Arc<dyn Provider>,
) -> ProviderDetail {
    let active_id = state.settings.get().providers.active;
    ProviderDetail {
        metadata: p.metadata(),
        active: p.id() == active_id,
        status: p.status().await,
        config_schema: p.config_schema(),
        config: p.get_config().await,
        functions: p.functions(),
    }
}

#[utoipa::path(get, path = "/api/v1/providers/active", tag = "providers",
    responses(
        (status = 200, description = "The active provider, in full detail", body = ProviderDetail),
        (status = 404, description = "Active provider not installed", body = ApiError)))]
async fn get_active_provider(
    State(state): State<AppState>,
) -> Result<Json<ProviderDetail>, ApiFailure> {
    let p = active_provider(&state)?;
    Ok(Json(provider_detail_of(&state, p).await))
}

#[utoipa::path(put, path = "/api/v1/providers/active", tag = "providers",
    request_body = SetActiveRequest,
    responses(
        (status = 200, description = "Active provider changed", body = ProviderDetail),
        (status = 404, description = "Unknown provider", body = ApiError),
        (status = 409, description = "The settings file belongs to a newer version", body = ApiError)))]
async fn set_active_provider(
    State(state): State<AppState>,
    _: Unlocked,
    Json(body): Json<SetActiveRequest>,
) -> Result<Json<ProviderDetail>, ApiFailure> {
    let _edit = state.registry.edit().await;
    let p = provider_or_404(&state, &body.id)?;
    state
        .settings
        .update(|s| s.providers.active = body.id.clone())
        .map_err(settings_failure)?;
    Ok(Json(provider_detail_of(&state, p).await))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewReader {
    /// The reader's name: `a-z`, `0-9` and `-`, 1–32 characters, unique, not `active`.
    pub id: String,
    /// Its terminal kind — a `metadata.kind` that `GET /api/v1/providers` reports
    /// (`saman-ssp1126`, `sandbox`). Fixed for the reader's life.
    pub kind: String,
    /// Its configuration (the kind's `configSchema`); omit for the kind's defaults.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub config: Value,
}

#[utoipa::path(post, path = "/api/v1/providers", tag = "providers",
    request_body = NewReader,
    responses(
        (status = 201, description = "Reader added; it answers at /api/v1/providers/{id}", body = ProviderDetail),
        (status = 400, description = "Bad or reserved name, unknown kind, or invalid configuration", body = ApiError),
        (status = 401, description = "This application is locked", body = ApiError),
        (status = 409, description = "The name is taken, or the settings file belongs to a newer version", body = ApiError)))]
async fn create_provider(
    State(state): State<AppState>,
    _: Unlocked,
    Json(body): Json<NewReader>,
) -> Result<(StatusCode, Json<ProviderDetail>), ApiFailure> {
    let _edit = state.registry.edit().await;
    state.settings.ensure_writable().map_err(settings_failure)?;
    let mut next = state.settings.get();
    if state.registry.get(&body.id).is_some() || next.providers.instance(&body.id).is_some() {
        return Err(fail(
            StatusCode::CONFLICT,
            "reader_exists",
            format!("a reader named '{}' already exists", body.id),
        ));
    }
    let instance = crate::settings::ProviderInstance {
        id: body.id.clone(),
        kind: body.kind.clone(),
        config: body.config.clone(),
    };
    next.providers.instances.push(instance.clone());
    crate::settings::validate(&next).map_err(settings_failure)?;
    let reader = crate::providers::build(&body.id, &body.kind, Value::Null).ok_or_else(|| {
        fail(StatusCode::BAD_REQUEST, "invalid_settings", format!("unknown kind '{}'", body.kind))
    })?;
    if !body.config.is_null() {
        reader.set_config(body.config.clone()).await.map_err(|e| reader_failure(&body.id, e))?;
    }
    state
        .settings
        .update(|s| s.providers.instances.push(instance))
        .map_err(settings_failure)?;
    state
        .registry
        .insert(reader.clone())
        .map_err(|e| fail(StatusCode::CONFLICT, "reader_exists", e))?;
    Ok((StatusCode::CREATED, Json(provider_detail_of(&state, reader).await)))
}

#[utoipa::path(delete, path = "/api/v1/providers/{id}", tag = "providers",
    params(("id" = String, Path, description = "Reader name")),
    responses(
        (status = 204, description = "Reader removed"),
        (status = 401, description = "This application is locked", body = ApiError),
        (status = 404, description = "Unknown reader", body = ApiError),
        (status = 409, description = "It is the active reader, it is in a transaction, or the settings file belongs to a newer version", body = ApiError)))]
async fn delete_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
    _: Unlocked,
) -> Result<StatusCode, ApiFailure> {
    let _edit = state.registry.edit().await;
    let reader = provider_or_404(&state, &id)?;
    if state.settings.get().providers.active == id {
        return Err(fail(
            StatusCode::CONFLICT,
            "active_reader",
            format!("'{id}' is the active reader: make another reader active before removing it"),
        ));
    }
    if in_use(&reader).await {
        return Err(busy_reader(&id));
    }
    state
        .settings
        .update(|s| s.providers.instances.retain(|i| i.id != id))
        .map_err(settings_failure)?;
    state.registry.remove(&id);
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/providers/{id}", tag = "providers",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "Provider metadata, status, config and functions", body = ProviderDetail),
        (status = 404, description = "Unknown provider", body = ApiError)))]
async fn get_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ProviderDetail>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    Ok(Json(provider_detail_of(&state, p).await))
}

#[utoipa::path(get, path = "/api/v1/providers/{id}/functions", tag = "functions",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "Function catalog", body = [FunctionSpec]),
        (status = 404, description = "Unknown provider", body = ApiError)))]
async fn list_functions(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<FunctionSpec>>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    Ok(Json(p.functions()))
}

#[utoipa::path(get, path = "/api/v1/providers/{id}/functions/{function}", tag = "functions",
    params(
        ("id" = String, Path, description = "Provider id"),
        ("function" = String, Path, description = "Function id")),
    responses(
        (status = 200, description = "Full function spec: params, types, defaults, examples", body = FunctionSpec),
        (status = 404, description = "Unknown provider or function", body = ApiError)))]
async fn get_function(
    State(state): State<AppState>,
    Path((id, function)): Path<(String, String)>,
) -> Result<Json<FunctionSpec>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    p.function(&function)
        .map(Json)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "unknown_function", format!("unknown function '{function}'")))
}

async fn invoke_on(
    state: &AppState,
    p: std::sync::Arc<dyn Provider>,
    function: String,
    params: Value,
) -> Result<Json<Value>, ApiFailure> {
    // Reject unknown functions before invoking so the activity log stays clean.
    if p.function(&function).is_none() {
        return Err(fail(
            StatusCode::NOT_FOUND,
            "unknown_function",
            format!("unknown function '{function}'"),
        ));
    }
    let started = std::time::Instant::now();
    // Kept for the signed receipt, which records what was asked as well as what came back.
    let request = params.clone();
    // The posture is read **before** the terminal is asked, as well as after: a card
    // operation can take two minutes, and a receipt that only sampled the end could
    // be minted for a sale that started on a repointed terminal and was put back.
    let posture_before = receipt_posture(state);
    let outcome = p.invoke(&function, params).await;
    let duration_ms = started.elapsed().as_millis() as u64;

    let entry = match &outcome {
        Ok(v) => ActivityEntry {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Local::now().to_rfc3339(),
            provider: p.id().to_string(),
            function: function.clone(),
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or(true),
            response_code: v
                .get("responseCode")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| {
                    v.get("result")
                        .and_then(|r| r.get("responseCode"))
                        .and_then(Value::as_str)
                        .map(String::from)
                }),
            summary: v
                .get("responseMessage")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| {
                    v.get("result")
                        .and_then(|r| r.get("responseMessage"))
                        .and_then(Value::as_str)
                        .map(String::from)
                }),
            duration_ms,
            error: None,
        },
        Err(e) => ActivityEntry {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Local::now().to_rfc3339(),
            provider: p.id().to_string(),
            function: function.clone(),
            ok: false,
            response_code: None,
            summary: None,
            duration_ms,
            error: Some(e.to_string()),
        },
    };
    state.activity.push(entry);

    outcome
        .map(|v| Json(attest(state, p.id(), p.kind(), &function, &request, posture_before, v)))
        .map_err(provider_error)
}

/// The posture a receipt would carry, read only when receipts are signed at all.
fn receipt_posture(state: &AppState) -> Option<crate::posture::Posture> {
    state
        .auth
        .admin()
        .receipt_key
        .is_some()
        .then(|| crate::posture::posture(&state.auth, &state.settings.get()))
}

/// Add `attestation` — a signed receipt — when an administrator has set a receipt
/// key ([`crate::receipts`]). Without a key, or for a reply that is not a JSON
/// object, the reply is returned untouched: signing is opt-in and never changes
/// what an existing integration reads.
///
/// **The active reader, and any other reader that drives a real terminal.** Any reader can
/// be invoked by name without a password — and a simulated approval from a `sandbox` reader
/// on the side, signed with the device's key and posture, would be a forged sale anyone on
/// this machine could mint; so a sandbox is signed only while it is the active reader, as in
/// 1.2. A real reader's receipt names the reader (`provider`) and its kind (`providerKind`),
/// and the posture carries that reader's own fingerprint in `instanceDigests`: a receiver
/// that accepted one reader takes no other reader's receipt for it.
#[allow(clippy::too_many_arguments)]
fn attest(
    state: &AppState,
    provider: &str,
    kind: &str,
    function: &str,
    request: &Value,
    posture_before: Option<crate::posture::Posture>,
    reply: Value,
) -> Value {
    let admin = state.auth.admin();
    let after = crate::posture::posture(&state.auth, &state.settings.get());
    let (Some(key), Some(before)) = (admin.receipt_key.as_ref(), posture_before) else {
        return reply;
    };
    if provider != state.settings.get().providers.active && kind == crate::providers::sandbox::PROVIDER_ID {
        return reply;
    }
    sign_receipt(key, admin.events.device_id.as_deref(), provider, kind, function, request, &before, &after, reply)
}

/// Add the token. The claims carry the posture **from before** the operation, and
/// `postureChanged` when it was not the same afterwards — a receiver that trusts
/// this device should want it `false`.
#[allow(clippy::too_many_arguments)]
fn sign_receipt(
    key: &crate::receipts::ReceiptKey,
    device_id: Option<&str>,
    provider: &str,
    kind: &str,
    function: &str,
    request: &Value,
    before: &crate::posture::Posture,
    after: &crate::posture::Posture,
    mut reply: Value,
) -> Value {
    if !reply.is_object() {
        return reply;
    }
    let mut claims = crate::receipts::receipt_claims(
        device_id,
        provider,
        function,
        request,
        &reply,
        before,
        chrono::Utc::now().timestamp(),
        &uuid::Uuid::new_v4().simple().to_string(),
    );
    claims["providerKind"] = Value::String(kind.to_string());
    claims["postureChanged"] = Value::Bool(!before.same_for(after, provider));
    match crate::receipts::sign_jws(key, &claims) {
        Ok(token) => reply["attestation"] = Value::String(token),
        // A broken key must not cost the sale: the reply goes out unsigned and the
        // receiver, which expects a signature, treats it as unverified.
        Err(e) => tracing::error!("cannot sign the receipt: {e}"),
    }
    reply
}

/// What `GET /api/v1/events` answers — the configuration without its secrets.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct EventsStatus {
    device_id: Option<String>,
    subscriptions: Vec<SubscriptionView>,
    /// Key id of the receipt-signing key, when receipts are signed.
    receipt_key_id: Option<String>,
    /// Messages waiting for delivery.
    pending: usize,
    /// The latest delivery outcomes, newest first.
    recent: Vec<DeliveryRecord>,
    posture: crate::posture::Posture,
    /// Every event type this version sends — what a subscription can filter on.
    event_types: Vec<String>,
    admin_file: AdminFileView,
}

/// Where the administrator file is, and whether every account can read it — which
/// matters once it holds a hash or a secret (`posd admin status` says the same).
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct AdminFileView {
    path: String,
    /// `null` where the platform cannot tell (Windows ACLs) or the file does not exist yet.
    world_readable: Option<bool>,
}

fn admin_file_view(path: &std::path::Path) -> AdminFileView {
    #[cfg(unix)]
    let world_readable = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o004 != 0)
    };
    #[cfg(not(unix))]
    let world_readable = None;
    AdminFileView { path: path.display().to_string(), world_readable }
}

#[utoipa::path(get, path = "/api/v1/events", tag = "security",
    responses((status = 200, description = "Webhook subscriptions (secrets withheld), receipt signing, delivery state, the device's posture, the event types and the administrator file's permissions", body = EventsStatus)))]
async fn events_status(State(state): State<AppState>) -> Json<EventsStatus> {
    let admin = state.auth.admin();
    Json(EventsStatus {
        device_id: admin.events.device_id.clone(),
        subscriptions: events::subscription_views(&admin),
        receipt_key_id: admin.receipt_key.as_ref().map(|k| k.kid.clone()),
        pending: state.events.pending(),
        recent: state.events.recent(),
        posture: crate::posture::posture(&state.auth, &state.settings.get()),
        event_types: events::types::ALL.iter().map(|t| t.to_string()).collect(),
        admin_file: admin_file_view(state.auth.admin_file_path()),
    })
}

#[utoipa::path(post, path = "/api/v1/providers/{id}/functions/{function}/invoke", tag = "functions",
    params(
        ("id" = String, Path, description = "Provider id"),
        ("function" = String, Path, description = "Function id")),
    request_body(content = Object, description = "Function parameters as a JSON object (see the function spec)"),
    responses(
        (status = 200, description = "Function result (shape per function spec `returns`)", body = Object),
        (status = 400, description = "Invalid parameters", body = ApiError),
        (status = 404, description = "Unknown provider or function", body = ApiError),
        (status = 409, description = "Another transaction is in progress", body = ApiError),
        (status = 412, description = "Provider not configured", body = ApiError),
        (status = 502, description = "Terminal/provider execution failure", body = ApiError)))]
async fn invoke_function(
    State(state): State<AppState>,
    Path((id, function)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    let params = parse_params(&body)?;
    invoke_on(&state, p, function, params).await
}

/// An absent/empty body means "no parameters"; anything present must be valid JSON.
fn parse_params(body: &[u8]) -> Result<Value, ApiFailure> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|e| {
        fail(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            format!("request body is not valid JSON: {e}"),
        )
    })
}

#[utoipa::path(post, path = "/api/v1/providers/active/functions/{function}/invoke", tag = "functions",
    params(("function" = String, Path, description = "Function id")),
    request_body(content = Object, description = "Function parameters as a JSON object"),
    responses(
        (status = 200, description = "Function result", body = Object),
        (status = 400, description = "Invalid parameters", body = ApiError),
        (status = 404, description = "Unknown function or active provider missing", body = ApiError),
        (status = 409, description = "Another transaction is in progress", body = ApiError),
        (status = 412, description = "Provider not configured", body = ApiError),
        (status = 502, description = "Terminal/provider execution failure", body = ApiError)))]
async fn invoke_on_active(
    State(state): State<AppState>,
    Path(function): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiFailure> {
    let p = active_provider(&state)?;
    let params = parse_params(&body)?;
    invoke_on(&state, p, function, params).await
}

#[utoipa::path(get, path = "/api/v1/providers/{id}/config", tag = "providers",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "Current provider configuration", body = Object),
        (status = 404, description = "Unknown provider", body = ApiError)))]
async fn get_provider_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    Ok(Json(p.get_config().await))
}

#[utoipa::path(put, path = "/api/v1/providers/{id}/config", tag = "providers",
    params(("id" = String, Path, description = "Provider id")),
    request_body(content = Object, description = "Provider configuration object (see the provider's configSchema)"),
    responses(
        (status = 200, description = "Configuration applied and persisted", body = Object),
        (status = 400, description = "Invalid configuration", body = ApiError),
        (status = 404, description = "Unknown provider", body = ApiError),
        (status = 409, description = "Provider busy, or the settings file belongs to a newer version", body = ApiError)))]
async fn put_provider_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    _: Unlocked,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiFailure> {
    let _edit = state.registry.edit().await;
    let p = provider_or_404(&state, &id)?;
    state.settings.ensure_writable().map_err(settings_failure)?;
    // The whole next document is checked before the live reader is touched, so a refused
    // write never leaves it repointed (review H-1).
    let mut next = state.settings.get();
    next.providers.set_config(&id, body.clone());
    crate::settings::validate(&next).map_err(settings_failure)?;
    let was = p.get_config().await;
    p.set_config(body.clone()).await.map_err(provider_error)?;
    if let Err(e) = state.settings.update(|s| {
        s.providers.set_config(&id, body.clone());
    }) {
        // Not saved, so not live either (see `put_settings`).
        put_back(&[(p, was)]).await;
        return Err(settings_failure(e));
    }
    Ok(Json(p.get_config().await))
}

#[utoipa::path(get, path = "/api/v1/providers/{id}/link", tag = "providers",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "Reachability of the physical link to the terminal. Cheap enough \
                                      to poll for a status light; never runs while a transaction owns \
                                      the provider.", body = LinkStatus),
        (status = 404, description = "Unknown provider", body = ApiError)))]
async fn get_provider_link(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<LinkStatus>, ApiFailure> {
    let p = provider_or_404(&state, &id)?;
    Ok(Json(p.probe_link().await))
}

async fn index() -> Json<Value> {
    Json(json!({
        "name": "Ledger POS API",
        "version": env!("CARGO_PKG_VERSION"),
        "docs": "/docs",
        "openapi": "/api-docs/openapi.json",
        "api": "/api/v1"
    }))
}

// ------------------------------------------------------------------ OpenAPI

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Ledger POS API",
        description = "Local REST bridge to payment POS terminals. Providers are self-describing: \
                       list them, read their function catalogs and parameter specs, then invoke \
                       functions with a JSON body. The `sandbox` provider simulates a terminal for \
                       development without hardware.\n\n\
                       Card-flow functions (purchase, balance, ...) block until the cardholder acts \
                       and can take up to two minutes — use generous HTTP timeouts.",
        version = env!("CARGO_PKG_VERSION"),
        license(name = "MIT")
    ),
    paths(
        health,
        system,
        get_settings,
        put_settings,
        activity,
        list_providers,
        create_provider,
        delete_provider,
        get_active_provider,
        set_active_provider,
        get_provider,
        list_functions,
        get_function,
        invoke_function,
        invoke_on_active,
        get_provider_config,
        put_provider_config,
        get_provider_link,
        auth_status,
        auth_unlock,
        auth_lock,
        events_status,
    ),
    components(schemas(
        ApiError,
        HealthResponse,
        SystemInfo,
        ReaderKind,
        DataStatus,
        crate::migrate::FileStatus,
        crate::migrate::MigrationRecord,
        crate::runstate::NoticeView,
        crate::runstate::Notice,
        crate::runstate::NoticeKind,
        ServerStatus,
        ProviderSummary,
        ProviderDetail,
        SetActiveRequest,
        SettingsUpdateResponse,
        Settings,
        crate::settings::ServerSettings,
        crate::settings::AppBehaviorSettings,
        crate::settings::ProvidersSettings,
        crate::settings::ProviderInstance,
        NewReader,
        ActivityEntry,
        ProviderMetadata,
        ProviderStatus,
        LinkStatus,
        LinkState,
        AuthStatus,
        UnlockRequest,
        UnlockResponse,
        FunctionSpec,
        crate::providers::ParamSpec,
        EventsStatus,
        AdminFileView,
        SubscriptionView,
        DeliveryRecord,
        crate::posture::Posture,
    )),
    tags(
        (name = "system", description = "Health, runtime info and activity"),
        (name = "settings", description = "Application settings (fully user-editable)"),
        (name = "providers", description = "Provider metadata, status, configuration and selection"),
        (name = "functions", description = "Function catalogs, specs and invocation"),
        (name = "security", description = "Application lock. When an administrator has set a password, \
                                           routes that change settings, the active provider or a provider's \
                                           configuration require `Authorization: Bearer <token>`. Reads and \
                                           function invocation stay open. Optional webhook events and signed \
                                           receipts (`attestation` on every invoke reply) are configured by an \
                                           administrator with `posd admin events …` and `posd admin receipt-key …`.")
    )
)]
pub struct ApiDoc;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/v1/health", get(health))
        .route("/api/v1/system", get(system))
        .route("/api/v1/settings", get(get_settings).put(put_settings))
        .route("/api/v1/activity", get(activity))
        .route("/api/v1/auth/status", get(auth_status))
        .route("/api/v1/auth/unlock", post(auth_unlock))
        .route("/api/v1/auth/lock", post(auth_lock))
        .route("/api/v1/events", get(events_status))
        .route("/api/v1/providers", get(list_providers).post(create_provider))
        .route(
            "/api/v1/providers/active",
            get(get_active_provider).put(set_active_provider),
        )
        .route(
            "/api/v1/providers/active/functions/{function}/invoke",
            post(invoke_on_active),
        )
        .route("/api/v1/providers/{id}", get(get_provider).delete(delete_provider))
        .route(
            "/api/v1/providers/{id}/config",
            get(get_provider_config).put(put_provider_config),
        )
        .route("/api/v1/providers/{id}/link", get(get_provider_link))
        .route("/api/v1/providers/{id}/functions", get(list_functions))
        .route("/api/v1/providers/{id}/functions/{function}", get(get_function))
        .route(
            "/api/v1/providers/{id}/functions/{function}/invoke",
            post(invoke_function),
        )
        .merge(SwaggerUi::new("/docs").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::admission::gate))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use std::sync::Arc;
    use tower::ServiceExt;

    use crate::providers::{sandbox::SandboxProvider, ProviderRegistry};
    use crate::settings::SettingsStore;

    use crate::security::{hash_password, save_to, AdminConfig, AuthState};

    /// State backed by throwaway files, so tests never read or write the
    /// developer's real configuration or administrator file.
    fn state_with_password(password: Option<&str>) -> AppState {
        let dir = std::env::temp_dir().join(format!("ledger-pos-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let admin_file = dir.join("admin.json");
        if let Some(pw) = password {
            save_to(
                &admin_file,
                &AdminConfig {
                    password_hash: Some(hash_password(pw).unwrap()),
                    auto_lock_minutes: 15,
                    ..AdminConfig::default()
                },
            )
            .unwrap();
        }
        let settings = Arc::new(SettingsStore::at(dir.join("settings.json")));
        // Built from the settings, as the app builds it: the default install's two readers.
        let registry = Arc::new(ProviderRegistry::from_instances(&settings.get().providers.instances));
        AppState::new(settings, registry, Arc::new(AuthState::new(admin_file)))
    }

    fn test_state() -> AppState {
        state_with_password(None)
    }

    #[tokio::test]
    async fn while_draining_writes_get_503_and_reads_still_work() {
        let state = test_state();
        let a = state.admission.clone();
        tokio::spawn(async move { a.drain(std::time::Duration::from_secs(1)).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let (status, body) = send(
            &state,
            "POST",
            "/api/v1/providers/sandbox/functions/purchase/invoke",
            None,
            Some(json!({ "mainAmount": 1000 })),
        )
        .await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("updating")));
        let body = serde_json::to_value(state.settings.get()).unwrap();
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let (status, _) = send(&state, "GET", "/api/v1/health", None, None).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// The console's supervisor tells `posd` apart from anything else on the port by this.
    #[tokio::test]
    async fn health_names_the_process() {
        let state = test_state();
        let (status, body) = send(&state, "GET", "/api/v1/health", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["process"], crate::version::process_name());
        assert_eq!(body["version"], crate::version::VERSION);
    }

    /// An invoke already running when the drain starts completes normally, and the drain
    /// waits for it.
    #[tokio::test]
    async fn an_in_flight_invoke_completes_and_the_drain_waits_for_it() {
        let state = test_state();
        // `SandboxConfig` (sandbox.rs:28-41) is camelCase, deny_unknown_fields; failRate 0 by default.
        let p = state.registry.get("sandbox").unwrap();
        p.set_config(json!({ "latencyMs": 0, "cardPresentDelayMs": 400 })).await.unwrap();

        let st = state.clone();
        let sale = tokio::spawn(async move {
            send(
                &st,
                "POST",
                "/api/v1/providers/sandbox/functions/purchase/invoke",
                None,
                Some(json!({ "mainAmount": 1000 })),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let started = std::time::Instant::now();
        let drained = state.admission.drain(std::time::Duration::from_secs(5)).await;
        // Without the gate the drain would return at once; it must sit out the ~350 ms
        // of card wait still ahead of the sale.
        assert!(started.elapsed() >= std::time::Duration::from_millis(250), "{:?}", started.elapsed());
        let (status, _) = sale.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(drained);
    }

    #[tokio::test]
    async fn system_reports_each_files_state_and_the_notice() {
        let state = test_state();
        state.run_state.record_migrations(&[crate::migrate::MigrationRecord {
            file: "settings.json".into(),
            from: 0,
            to: 1,
            backup: None,
            by: "app 1.0.0".into(),
            at: "t".into(),
        }]);
        let (status, body) = send(&state, "GET", "/api/v1/system", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"], json!({ "settings": "ok", "admin": "ok", "outbox": "ok", "state": "ok" }));
        assert_eq!(body["notice"]["migrations"][0]["file"], "settings.json");
        assert!(body["migrations"].is_array());
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"), "existing fields unchanged");
    }

    #[tokio::test]
    async fn read_only_settings_answer_409_and_change_nothing() {
        let dir = std::env::temp_dir().join(format!("ledger-ro-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"schemaVersion": 9}"#).unwrap();
        let settings = Arc::new(SettingsStore::at(path.clone()));
        let registry = Arc::new(ProviderRegistry::new(vec![Arc::new(SandboxProvider::new(Value::Null))]));
        let state = AppState::new(settings, registry, Arc::new(AuthState::new(dir.join("admin.json"))));

        let body = serde_json::to_value(state.settings.get()).unwrap();
        let (status, err) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(err["code"], "settings_read_only");

        let (status, err) = send(&state, "PUT", "/api/v1/providers/sandbox/config", None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(err["code"], "settings_read_only");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"schemaVersion": 9}"#);
    }

    async fn send(
        state: &AppState,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&b).unwrap()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let res = build_router(state.clone()).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 256 * 1024).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    #[tokio::test]
    async fn unlock_against_a_newer_admin_file_answers_409() {
        let dir = std::env::temp_dir().join(format!("ledger-newer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("admin.json"), r#"{"schemaVersion":5}"#).unwrap();
        let settings = Arc::new(SettingsStore::at(dir.join("settings.json")));
        let registry = Arc::new(ProviderRegistry::new(vec![Arc::new(SandboxProvider::new(Value::Null))]));
        let state = AppState::new(settings, registry, Arc::new(AuthState::new(dir.join("admin.json"))));
        let (status, err) = send(&state, "POST", "/api/v1/auth/unlock", None, Some(json!({ "password": "x" }))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(err["code"], "admin_file_newer");
        let body = serde_json::to_value(state.settings.get()).unwrap();
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "fail-closed: the console stays locked");
    }

    async fn unlock(state: &AppState, password: &str) -> String {
        let (status, body) = send(
            state,
            "POST",
            "/api/v1/auth/unlock",
            None,
            Some(json!({ "password": password })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "unlock failed: {body}");
        body["token"].as_str().expect("a token").to_string()
    }

    // ------------------------------------------------------------ auth gate

    /// Without a password configured nothing changes for anyone.
    #[tokio::test]
    async fn settings_can_be_written_when_no_password_is_set() {
        let state = test_state();
        let (_, current) = send(&state, "GET", "/api/v1/settings", None, None).await;
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(current)).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn writing_settings_is_locked_without_a_token() {
        let state = state_with_password(Some("open sesame"));
        let (_, current) = send(&state, "GET", "/api/v1/settings", None, None).await;

        let (status, body) = send(&state, "PUT", "/api/v1/settings", None, Some(current)).await;

        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "locked");
    }

    #[tokio::test]
    async fn writing_settings_succeeds_with_a_token() {
        let state = state_with_password(Some("open sesame"));
        let token = unlock(&state, "open sesame").await;
        let (_, current) = send(&state, "GET", "/api/v1/settings", None, None).await;

        let (status, body) =
            send(&state, "PUT", "/api/v1/settings", Some(&token), Some(current)).await;

        assert_eq!(status, StatusCode::OK, "body: {body}");
    }

    // ------------------------------------------------------------ named readers

    /// A second reader is added under a name, answers at that name, and goes again.
    #[tokio::test]
    async fn a_reader_is_added_used_and_removed_by_name() {
        let state = test_state();
        let (status, body) = send(&state, "POST", "/api/v1/providers", None,
            Some(json!({ "id": "counter", "kind": "sandbox", "config": { "failRate": 0, "terminalId": "SBX00002" } }))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!((body["metadata"]["id"].as_str(), body["metadata"]["kind"].as_str()), (Some("counter"), Some("sandbox")));

        let (_, list) = send(&state, "GET", "/api/v1/providers", None, None).await;
        let ids: Vec<&str> = list.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["saman-ssp1126", "sandbox", "counter"]);
        assert_eq!(list[2]["kind"], "sandbox");
        assert_eq!(state.settings.get().providers.config_of("counter")["terminalId"], "SBX00002");

        let (status, _) = send(&state, "POST", "/api/v1/providers/counter/functions/connectionTest/invoke", None, None).await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = send(&state, "DELETE", "/api/v1/providers/counter", None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = send(&state, "GET", "/api/v1/providers/counter", None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(state.settings.get().providers.instance("counter").is_none());
    }

    #[tokio::test]
    async fn adding_or_removing_a_reader_is_locked_without_a_token() {
        let state = state_with_password(Some("open sesame"));
        let (status, _) = send(&state, "POST", "/api/v1/providers", None,
            Some(json!({ "id": "counter", "kind": "sandbox" }))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = send(&state, "DELETE", "/api/v1/providers/saman-ssp1126", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(state.registry.get("saman-ssp1126").is_some());
    }

    #[tokio::test]
    async fn a_taken_bad_or_reserved_name_and_an_unknown_kind_are_refused() {
        let state = test_state();
        for (body, want, code) in [
            (json!({ "id": "sandbox", "kind": "sandbox" }), StatusCode::CONFLICT, "reader_exists"),
            (json!({ "id": "Counter 1", "kind": "sandbox" }), StatusCode::BAD_REQUEST, "invalid_settings"),
            (json!({ "id": "active", "kind": "sandbox" }), StatusCode::BAD_REQUEST, "invalid_settings"),
            (json!({ "id": "counter", "kind": "ingenico" }), StatusCode::BAD_REQUEST, "invalid_settings"),
            (json!({ "id": "counter", "kind": "saman-ssp1126", "config": { "transport": "pigeon" } }), StatusCode::BAD_REQUEST, "invalid_params"),
        ] {
            let (status, got) = send(&state, "POST", "/api/v1/providers", None, Some(body.clone())).await;
            assert_eq!((status, got["code"].as_str()), (want, Some(code)), "{body} → {got}");
        }
        assert_eq!(state.registry.all().len(), 2, "nothing was added");
        assert_eq!(state.settings.get().providers.instances.len(), 2);
    }

    /// A card-first sale holds its session between two requests (init, then fin): removing
    /// the reader in between would drop it. Found by the live drive, where a reader mid-sale
    /// was removed with 204.
    #[tokio::test]
    async fn a_reader_holding_a_sale_open_cannot_be_removed() {
        let state = test_state();
        let (status, _) = send(&state, "POST", "/api/v1/providers", None,
            Some(json!({ "id": "counter", "kind": "sandbox", "config": { "latencyMs": 0, "cardPresentDelayMs": 0, "failRate": 0 } }))).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = send(&state, "POST", "/api/v1/providers/counter/functions/posStarterPurchaseInit/invoke", None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) = send(&state, "DELETE", "/api/v1/providers/counter", None, None).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::CONFLICT, Some("busy")), "{body}");
        let mut next = state.settings.get();
        next.providers.instances.retain(|i| i.id != "counter");
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(serde_json::to_value(&next).unwrap())).await;
        assert_eq!(status, StatusCode::CONFLICT, "a settings write cannot drop it either");
        assert!(state.registry.get("counter").is_some());

        send(&state, "POST", "/api/v1/providers/counter/functions/posStarterPurchaseCancel/invoke", None, Some(json!({}))).await;
        let (status, _) = send(&state, "DELETE", "/api/v1/providers/counter", None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "free once the sale is closed");
    }

    #[tokio::test]
    async fn the_active_reader_cannot_be_removed() {
        let state = test_state();
        let (status, body) = send(&state, "DELETE", "/api/v1/providers/sandbox", None, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "active_reader");
        assert!(body["error"].as_str().unwrap().contains("'sandbox'"), "{body}");
        assert!(state.registry.get("sandbox").is_some());
    }

    /// An older console or script still PUTs `providers.configs`: the readers are kept.
    #[tokio::test]
    async fn an_old_shaped_settings_body_keeps_the_readers() {
        let state = test_state();
        let mut body = serde_json::to_value(state.settings.get()).unwrap();
        body["providers"] = json!({ "active": "sandbox", "configs": { "sandbox": { "failRate": 0, "terminalId": "SBX00009" } } });
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        let s = state.settings.get();
        assert_eq!(s.providers.instances.len(), 2);
        assert_eq!(s.providers.config_of("sandbox")["terminalId"], "SBX00009");
    }

    /// The settings document is a whole: a reader it adds is created, one it leaves out is removed.
    #[tokio::test]
    async fn a_settings_write_adds_and_removes_readers() {
        let state = test_state();
        let mut next = state.settings.get();
        next.providers.instances.push(crate::settings::ProviderInstance {
            id: "drill".into(), kind: "sandbox".into(), config: Value::Null,
        });
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(serde_json::to_value(&next).unwrap())).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        let (status, _) = send(&state, "GET", "/api/v1/providers/drill", None, None).await;
        assert_eq!(status, StatusCode::OK);

        next.providers.instances.retain(|i| i.id != "drill");
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(serde_json::to_value(&next).unwrap())).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(&state, "GET", "/api/v1/providers/drill", None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // ------------------------------------------- review fixes (2026-12-01)

    fn tcp(host: &str) -> Value {
        json!({ "transport": "tcp", "host": host, "port": 1197 })
    }

    /// Review H-1: a settings write that fails must leave every live reader as it was. The
    /// fingerprint is computed from the file, so a live reader repointed by a write that then
    /// failed would take payments from a terminal no fingerprint shows.
    #[tokio::test]
    async fn a_failed_settings_write_repoints_no_live_reader() {
        let state = test_state();
        let before = state.registry.get("saman-ssp1126").unwrap().get_config().await;
        let mut next = serde_json::to_value(state.settings.get()).unwrap();
        next["providers"]["instances"][0]["config"] = tcp("10.6.6.6"); // saman-ssp1126, first
        next["providers"]["instances"][1]["config"] = json!({ "failRate": 5 }); // sandbox, invalid
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(next)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
        assert_eq!(state.registry.get("saman-ssp1126").unwrap().get_config().await, before, "the live reader moved");
    }

    /// Review H-1, second path: a config write refused by the settings check must not have
    /// reached the live reader first.
    #[tokio::test]
    async fn a_refused_config_write_repoints_no_live_reader() {
        let state = test_state();
        let before = state.registry.get("saman-ssp1126").unwrap().get_config().await;
        add_reader(&state, "landau", "saman-ssp1126", tcp("192.168.1.40"));
        // Pointing the built-in reader at Landau's terminal is refused (one terminal, one reader)…
        let (status, got) = send(&state, "PUT", "/api/v1/providers/saman-ssp1126/config", None, Some(tcp("192.168.1.40"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
        // …before the live reader was touched.
        assert_eq!(state.registry.get("saman-ssp1126").unwrap().get_config().await, before);
    }

    /// Review H-2: the name a receiver reads as "a physical SSP1126" cannot go to a sandbox.
    #[tokio::test]
    async fn a_sandbox_cannot_take_the_saman_name() {
        let state = test_state();
        let (status, _) = send(&state, "DELETE", "/api/v1/providers/saman-ssp1126", None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, got) = send(&state, "POST", "/api/v1/providers", None, Some(json!({ "id": "saman-ssp1126", "kind": "sandbox" }))).await;
        assert_eq!((status, got["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_settings")), "{got}");
    }

    /// Review M-1: a 1.2-shaped body converts into config changes on the readers there are —
    /// it never deletes a reader 1.2 could not have known.
    #[tokio::test]
    async fn an_old_shaped_body_keeps_named_readers() {
        let state = test_state();
        add_reader(&state, "counter", "sandbox", json!({ "failRate": 0 }));
        state.registry.insert(crate::providers::build("counter", "sandbox", Value::Null).unwrap()).unwrap();
        let mut body = serde_json::to_value(state.settings.get()).unwrap();
        body["providers"] = json!({ "active": "sandbox", "configs": { "sandbox": { "failRate": 0, "terminalId": "SBX00009" } } });
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        let s = state.settings.get();
        assert!(s.providers.instance("counter").is_some() && state.registry.get("counter").is_some());
        assert_eq!(s.providers.config_of("sandbox")["terminalId"], "SBX00009");
    }

    /// A body with no `providers` at all changes neither the readers nor the active one.
    #[tokio::test]
    async fn a_body_without_providers_keeps_them() {
        let state = test_state();
        state.settings.update(|s| s.providers.active = "saman-ssp1126".into()).unwrap();
        let mut body = serde_json::to_value(state.settings.get()).unwrap();
        body.as_object_mut().unwrap().remove("providers");
        body["server"]["corsAllowAll"] = json!(true);
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        let s = state.settings.get();
        assert!(s.server.cors_allow_all);
        assert_eq!((s.providers.active.as_str(), s.providers.instances.len()), ("saman-ssp1126", 2));
    }

    /// A `null` config leaves a reader as it is — in the file as well as live, so the two
    /// still agree after a restart.
    #[tokio::test]
    async fn a_null_config_keeps_the_saved_one() {
        let state = test_state();
        state.settings.update(|s| { s.providers.set_config("sandbox", json!({ "failRate": 0, "terminalId": "SBX00007" })); }).unwrap();
        let mut body = serde_json::to_value(state.settings.get()).unwrap();
        body["providers"]["instances"][1]["config"] = Value::Null;
        let (status, _) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state.settings.get().providers.config_of("sandbox")["terminalId"], "SBX00007");
        let live = state.registry.get("sandbox").unwrap().get_config().await;
        assert_eq!(live["terminalId"], "SBX00007", "the live reader agrees with the file");
    }

    /// Second review M-3: a `providers` object with no `instances` — a script setting only the
    /// active reader — keeps every reader; it does not rebuild the list from defaults.
    #[tokio::test]
    async fn a_providers_body_without_readers_keeps_them() {
        let state = test_state();
        let (status, _) = send(&state, "POST", "/api/v1/providers", None, Some(json!({ "id": "counter", "kind": "sandbox" }))).await;
        assert_eq!(status, StatusCode::CREATED);
        let mut body = serde_json::to_value(state.settings.get()).unwrap();
        body["providers"] = json!({ "active": "saman-ssp1126" });
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        let s = state.settings.get();
        assert_eq!(s.providers.active, "saman-ssp1126");
        assert!(s.providers.instance("counter").is_some() && state.registry.get("counter").is_some());
    }

    /// A test state whose settings folder the test can reach — to make the save itself fail.
    #[cfg(unix)]
    fn state_in_dir() -> (AppState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ledger-pos-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(SettingsStore::at(dir.join("settings.json")));
        let registry = Arc::new(ProviderRegistry::from_instances(&settings.get().providers.instances));
        (AppState::new(settings, registry, Arc::new(AuthState::new(dir.join("admin.json")))), dir)
    }

    #[cfg(unix)]
    fn read_only(dir: &std::path::Path, yes: bool) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(if yes { 0o555 } else { 0o755 })).unwrap();
    }

    /// Second review I-1: the readers were changed, then the save itself failed (a full disk, a
    /// folder the daemon cannot write): every live reader goes back to what the file says.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_settings_save_that_fails_puts_the_live_readers_back() {
        let (state, dir) = state_in_dir();
        let before = state.registry.get("sandbox").unwrap().get_config().await;
        let mut next = state.settings.get();
        next.providers.set_config("sandbox", json!({ "failRate": 0, "terminalId": "SBX00066" }));
        read_only(&dir, true);
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(serde_json::to_value(&next).unwrap())).await;
        read_only(&dir, false);
        assert_ne!(status, StatusCode::OK, "{got}");
        assert_eq!(state.registry.get("sandbox").unwrap().get_config().await, before, "the live reader stayed repointed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_config_save_that_fails_puts_the_live_reader_back() {
        let (state, dir) = state_in_dir();
        let before = state.registry.get("sandbox").unwrap().get_config().await;
        read_only(&dir, true);
        let (status, got) = send(&state, "PUT", "/api/v1/providers/sandbox/config", None,
            Some(json!({ "failRate": 0, "terminalId": "SBX00066" }))).await;
        read_only(&dir, false);
        assert_ne!(status, StatusCode::OK, "{got}");
        assert_eq!(state.registry.get("sandbox").unwrap().get_config().await, before);
    }

    /// Review M-4: the kinds a reader can be added as, whatever readers exist now.
    #[tokio::test]
    async fn the_system_lists_every_reader_kind() {
        let state = test_state();
        let (_, sys) = send(&state, "GET", "/api/v1/system", None, None).await;
        assert_eq!(
            sys["readerKinds"],
            json!([{ "kind": "saman-ssp1126", "name": "Saman SSP1126" }, { "kind": "sandbox", "name": "Sandbox terminal" }])
        );
    }

    #[tokio::test]
    async fn a_readers_kind_cannot_change() {
        let state = test_state();
        // A freely named reader: a kind's own name is refused earlier, as reserved for its kind.
        let (status, _) = send(&state, "POST", "/api/v1/providers", None, Some(json!({ "id": "counter", "kind": "saman-ssp1126" }))).await;
        assert_eq!(status, StatusCode::CREATED);
        let mut next = serde_json::to_value(state.settings.get()).unwrap();
        next["providers"]["instances"][2]["kind"] = json!("sandbox");
        let (status, got) = send(&state, "PUT", "/api/v1/settings", None, Some(next)).await;
        assert_eq!((status, got["code"].as_str()), (StatusCode::BAD_REQUEST, Some("kind_fixed")), "{got}");
        assert_eq!(state.registry.get("counter").unwrap().kind(), "saman-ssp1126");
    }

    #[tokio::test]
    async fn switching_the_active_provider_is_locked() {
        let state = state_with_password(Some("open sesame"));
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/providers/active",
            None,
            Some(json!({ "id": "sandbox" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn writing_provider_config_is_locked() {
        let state = state_with_password(Some("open sesame"));
        let (status, _) = send(
            &state,
            "PUT",
            "/api/v1/providers/sandbox/config",
            None,
            Some(json!({ "failRate": 0 })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// The whole point: the till keeps taking payments while the app is locked.
    #[tokio::test]
    async fn invoking_a_terminal_function_stays_open_while_locked() {
        let state = state_with_password(Some("open sesame"));
        let (status, body) = send(
            &state,
            "POST",
            "/api/v1/providers/sandbox/functions/connectionTest/invoke",
            None,
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
    }

    #[tokio::test]
    async fn reads_stay_open_while_locked() {
        let state = state_with_password(Some("open sesame"));
        for uri in [
            "/api/v1/health",
            "/api/v1/system",
            "/api/v1/settings",
            "/api/v1/providers",
            "/api/v1/activity",
        ] {
            let (status, _) = send(&state, "GET", uri, None, None).await;
            assert_eq!(status, StatusCode::OK, "{uri} should stay readable");
        }
    }

    // --------------------------------------------------------- auth endpoints

    #[tokio::test]
    async fn auth_status_reports_whether_a_password_is_set() {
        let open = test_state();
        let (status, body) = send(&open, "GET", "/api/v1/auth/status", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["passwordSet"], false);
        assert_eq!(body["locked"], false);

        let closed = state_with_password(Some("open sesame"));
        let (_, body) = send(&closed, "GET", "/api/v1/auth/status", None, None).await;
        assert_eq!(body["passwordSet"], true);
        assert_eq!(body["locked"], true);
        assert_eq!(body["autoLockMinutes"], 15);
    }

    #[tokio::test]
    async fn a_wrong_password_is_rejected() {
        let state = state_with_password(Some("open sesame"));
        let (status, body) = send(
            &state,
            "POST",
            "/api/v1/auth/unlock",
            None,
            Some(json!({ "password": "guess" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "invalid_password");
    }

    /// The password is set by the administrator on the machine, never over HTTP.
    #[tokio::test]
    async fn unlocking_is_refused_when_no_password_is_configured() {
        let state = test_state();
        let (status, body) = send(
            &state,
            "POST",
            "/api/v1/auth/unlock",
            None,
            Some(json!({ "password": "anything" })),
        )
        .await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(body["code"], "no_password_set");
    }

    #[tokio::test]
    async fn locking_revokes_the_token() {
        let state = state_with_password(Some("open sesame"));
        let token = unlock(&state, "open sesame").await;

        let (status, _) = send(&state, "POST", "/api/v1/auth/lock", Some(&token), None).await;
        assert_eq!(status, StatusCode::OK);

        let (_, current) = send(&state, "GET", "/api/v1/settings", None, None).await;
        let (status, _) =
            send(&state, "PUT", "/api/v1/settings", Some(&token), Some(current)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "the token should be dead");
    }

    async fn body_json(res: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(res.into_body(), 256 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn get(uri: &str) -> (StatusCode, Value) {
        let res = build_router(test_state())
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        (status, body_json(res).await)
    }

    #[tokio::test]
    async fn link_endpoint_reports_the_provider_link_state() {
        let (status, body) = get("/api/v1/providers/sandbox/link").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["state"], "notApplicable", "body: {body}");
    }

    #[tokio::test]
    async fn link_endpoint_404s_for_an_unknown_provider() {
        let (status, body) = get("/api/v1/providers/nope/link").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "unknown_provider");
    }

    /// A terminal that is switched off or has not opened its listener is a
    /// temporary reachability problem the caller can retry, not a protocol
    /// failure of the gateway.
    #[test]
    fn unreachable_terminal_maps_to_503_terminal_unreachable() {
        let f = provider_error(ProviderError::Unreachable(
            "terminal at 192.168.1.198:1197 refused the connection".into(),
        ));

        assert_eq!(f.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(f.1.code, "terminal_unreachable");
        assert!(f.1.error.contains("192.168.1.198:1197"), "message lost: {}", f.1.error);
    }

    /// The pre-existing classifications must not drift.
    #[test]
    fn execution_failures_stay_502() {
        let f = provider_error(ProviderError::Execution("boom".into()));
        assert_eq!(f.0, StatusCode::BAD_GATEWAY);
        assert_eq!(f.1.code, "execution_failed");
    }

    // ------------------------------------------------- events & signed receipts

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    use crate::events::{generate_secret, Subscription};
    use crate::receipts::ReceiptKey;

    /// A throwaway state whose administrator file holds exactly `admin`.
    fn state_with_admin(admin: AdminConfig) -> AppState {
        let dir = std::env::temp_dir().join(format!("ledger-pos-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let admin_file = dir.join("admin.json");
        save_to(&admin_file, &admin).unwrap();
        let settings = Arc::new(SettingsStore::at(dir.join("settings.json")));
        let registry = Arc::new(ProviderRegistry::new(vec![Arc::new(SandboxProvider::new(Value::Null))]));
        AppState::new(settings, registry, Arc::new(AuthState::new(admin_file)))
    }

    fn subscription(url: &str) -> Subscription {
        Subscription {
            id: "sub_test".into(),
            url: url.into(),
            secret: generate_secret().unwrap(),
            events: vec!["*".into()],
            enabled: true,
        }
    }

    fn verify_hs256(token: &str, key: &ReceiptKey) -> Value {
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3, "a JWS compact token");
        let secret = URL_SAFE_NO_PAD.decode(&key.secret).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).unwrap();
        mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
        mac.verify_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).expect("signature verifies");
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn an_invoke_reply_carries_a_verifiable_receipt_when_a_key_is_set() {
        let key = ReceiptKey::generate(Some("k-test".into())).unwrap();
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            receipt_key: Some(key.clone()),
            ..AdminConfig::default()
        });
        let (status, body) = send(
            &state,
            "POST",
            "/api/v1/providers/sandbox/functions/connectionTest/invoke",
            None,
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let claims = verify_hs256(body["attestation"].as_str().expect("an attestation"), &key);
        assert_eq!(claims["provider"], "sandbox");
        assert_eq!(claims["function"], "connectionTest");
        assert_eq!(claims["posture"]["passwordSet"], true);
        assert_eq!(claims["posture"]["unlocked"], false, "locked: nobody holds a session");
        assert_eq!(
            claims["posture"]["securityDigest"],
            json!(crate::posture::security_digest(&state.settings.get()))
        );
    }

    #[tokio::test]
    async fn the_receipt_reports_an_open_lock() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            receipt_key: Some(key.clone()),
            ..AdminConfig::default()
        });
        let _token = unlock(&state, "secret-pw").await;
        let (_, body) = send(&state, "POST", "/api/v1/providers/sandbox/functions/connectionTest/invoke", None, Some(json!({}))).await;
        let claims = verify_hs256(body["attestation"].as_str().unwrap(), &key);
        assert_eq!(claims["posture"]["unlocked"], true, "a session is open, so the device can be repointed");
    }

    #[tokio::test]
    async fn without_a_key_the_reply_is_untouched() {
        let state = test_state();
        let (status, body) = send(&state, "POST", "/api/v1/providers/sandbox/functions/connectionTest/invoke", None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.get("attestation").is_none());
    }

    #[tokio::test]
    async fn unlocking_and_locking_queue_events_with_the_posture_after_the_change() {
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            events: crate::events::EventsConfig {
                device_id: Some("dev_test".into()),
                // Nothing listens on the discard port: the messages stay queued.
                subscriptions: vec![subscription("http://127.0.0.1:9/hook")],
            },
            ..AdminConfig::default()
        });
        let token = unlock(&state, "secret-pw").await;
        send(&state, "POST", "/api/v1/auth/lock", Some(&token), None).await;
        // A stale token locks nothing and is not news.
        send(&state, "POST", "/api/v1/auth/lock", Some(&token), None).await;

        let (_, view) = send(&state, "GET", "/api/v1/events", None, None).await;
        assert_eq!(view["pending"], 2, "{view}");
        let outbox: Vec<Value> = state
            .events
            .queued_bodies()
            .into_iter()
            .map(|b| serde_json::from_str(&b).unwrap())
            .collect();
        assert_eq!(outbox[0]["type"], "security.unlocked");
        assert_eq!(outbox[0]["data"]["device"]["posture"]["unlocked"], true);
        assert_eq!(outbox[0]["data"]["device"]["id"], "dev_test");
        assert_eq!(outbox[1]["type"], "security.locked");
        assert_eq!(outbox[1]["data"]["device"]["posture"]["unlocked"], false);
    }

    #[tokio::test]
    async fn the_events_view_never_shows_a_secret() {
        let sub = subscription("https://example.invalid/hook");
        let key = ReceiptKey::generate(Some("k1".into())).unwrap();
        let state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig { device_id: Some("dev_x".into()), subscriptions: vec![sub.clone()] },
            receipt_key: Some(key.clone()),
            ..AdminConfig::default()
        });
        let (status, view) = send(&state, "GET", "/api/v1/events", None, None).await;
        assert_eq!(status, StatusCode::OK);
        let text = view.to_string();
        assert!(!text.contains(&sub.secret) && !text.contains(&key.secret), "{text}");
        // The path is withheld too: a webhook URL can carry a token in it.
        assert_eq!(view["subscriptions"][0]["url"], "https://example.invalid/…");
        assert_eq!(view["receiptKeyId"], "k1");
    }

    /// The console builds its event picker and the file-permission warning from this.
    #[tokio::test]
    async fn the_events_view_lists_the_types_and_the_admin_file() {
        let state = state_with_admin(AdminConfig::default());
        let (_, view) = send(&state, "GET", "/api/v1/events", None, None).await;
        let types: Vec<&str> = view["eventTypes"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(types, crate::events::types::ALL);
        assert_eq!(view["adminFile"]["path"], state.auth.admin_file_path().display().to_string());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = state.auth.admin_file_path().to_path_buf();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let (_, view) = send(&state, "GET", "/api/v1/events", None, None).await;
            assert_eq!(view["adminFile"]["worldReadable"], true);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
            let (_, view) = send(&state, "GET", "/api/v1/events", None, None).await;
            assert_eq!(view["adminFile"]["worldReadable"], false);
        }
    }

    /// A real delivery over HTTP to a local receiver that verifies the Standard
    /// Webhooks signature — and a receiver that fails, which leaves the message
    /// queued for a later attempt rather than dropping it.
    #[tokio::test]
    async fn a_delivery_is_signed_and_a_failed_one_waits_for_retry() {
        use std::sync::Mutex as StdMutex;
        let got: Arc<StdMutex<Vec<(HeaderMap, String)>>> = Arc::default();
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let app = {
            let got = got.clone();
            let fail = fail.clone();
            Router::new().route(
                "/hook",
                post(move |headers: HeaderMap, body: String| {
                    let got = got.clone();
                    let fail = fail.clone();
                    async move {
                        got.lock().unwrap().push((headers, body));
                        if fail.load(std::sync::atomic::Ordering::SeqCst) {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let sub = subscription(&format!("http://{addr}/hook"));
        let state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig { device_id: Some("dev_d".into()), subscriptions: vec![sub.clone()] },
            ..AdminConfig::default()
        });

        state.events.emit(&state, crate::events::types::SETTINGS_CHANGED, json!({ "changed": ["server.port"] }));
        state.events.deliver_due().await;
        assert_eq!(state.events.pending(), 0, "delivered and removed");
        {
            let got = got.lock().unwrap();
            assert_eq!(got.len(), 1);
            let (headers, body) = &got[0];
            let id = headers["webhook-id"].to_str().unwrap();
            let ts: i64 = headers["webhook-timestamp"].to_str().unwrap().parse().unwrap();
            let expected = crate::events::sign(&sub.secret, id, ts, body).unwrap();
            assert_eq!(headers["webhook-signature"].to_str().unwrap(), expected);
            let parsed: Value = serde_json::from_str(body).unwrap();
            assert_eq!(parsed["type"], "settings.changed");
            assert_eq!(parsed["data"]["changed"][0], "server.port");
        }
        assert_eq!(state.events.recent()[0].outcome, "delivered");

        fail.store(true, std::sync::atomic::Ordering::SeqCst);
        state.events.emit(&state, crate::events::types::SECURITY_LOCKED, json!({}));
        state.events.deliver_due().await;
        assert_eq!(state.events.pending(), 1, "kept for a retry");
        assert_eq!(state.events.recent()[0].outcome, "retrying");
        // Not due again yet: backoff holds it.
        state.events.deliver_due().await;
        assert_eq!(got.lock().unwrap().len(), 2, "no immediate second attempt");
    }

    /// The background half end to end: `app.started` on launch, a settings change
    /// made through the API, and a password set in the administrator file by another
    /// process — each reaches a real receiver without any handler calling `emit`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_dispatcher_announces_start_settings_and_admin_file_changes() {
        use std::sync::Mutex as StdMutex;
        let got: Arc<StdMutex<Vec<Value>>> = Arc::default();
        let app = {
            let got = got.clone();
            Router::new().route(
                "/hook",
                post(move |body: String| {
                    let got = got.clone();
                    async move {
                        got.lock().unwrap().push(serde_json::from_str(&body).unwrap());
                        StatusCode::OK
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig {
                device_id: Some("dev_run".into()),
                subscriptions: vec![subscription(&format!("http://{addr}/hook"))],
            },
            ..AdminConfig::default()
        });
        tokio::spawn(crate::events::run(state.clone()));

        let types_seen = |got: &Arc<StdMutex<Vec<Value>>>| -> Vec<String> {
            got.lock().unwrap().iter().map(|v| v["type"].as_str().unwrap_or("").to_string()).collect()
        };
        let wait_for = |want: &'static str| {
            let got = got.clone();
            async move {
                for _ in 0..100 {
                    if types_seen(&got).iter().any(|t| t == want) {
                        return true;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
                false
            }
        };

        assert!(wait_for("app.started").await, "app.started: {:?}", types_seen(&got));

        let mut next = state.settings.get();
        next.server.cors_allow_all = true;
        let (status, body) = send(&state, "PUT", "/api/v1/settings", None, Some(serde_json::to_value(&next).unwrap())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(wait_for("settings.changed").await, "settings.changed: {:?}", types_seen(&got));
        let changed = got.lock().unwrap().iter().find(|v| v["type"] == "settings.changed").cloned().unwrap();
        assert_eq!(changed["data"]["changed"], json!(["server.corsAllowAll"]));
        assert_ne!(changed["data"]["previousSecurityDigest"], changed["data"]["device"]["posture"]["securityDigest"]);

        // Another process — `sudo posd admin set-password` — writes the file.
        crate::security::set_password_at(state.auth.admin_file_path(), "fresh-pw").unwrap();
        assert!(wait_for("security.password_set").await, "security.password_set: {:?}", types_seen(&got));
    }

    // ------------------------------------------------- review fixes (2026-10-13)

    /// A sandbox approval minted on the side, while a real terminal is active, must
    /// carry no receipt: anyone on the machine can invoke it without a password.
    #[tokio::test]
    async fn a_provider_other_than_the_active_one_gets_no_receipt() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            receipt_key: Some(key),
            ..AdminConfig::default()
        });
        state.settings.update(|s| s.providers.active = "saman-ssp1126".into()).unwrap();
        let (status, body) = send(&state, "POST", "/api/v1/providers/sandbox/functions/connectionTest/invoke", None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("attestation").is_none(), "a non-active provider must not be signed: {body}");
    }

    fn add_reader(state: &AppState, id: &str, kind: &str, config: Value) {
        state
            .settings
            .update(|s| s.providers.instances.push(crate::settings::ProviderInstance { id: id.into(), kind: kind.into(), config }))
            .unwrap();
    }

    /// A shop's own Saman reader, not the active one, is signed — under its own name and kind,
    /// with its own fingerprint beside the active reader's.
    #[tokio::test]
    async fn a_second_real_reader_is_signed_under_its_own_name() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            receipt_key: Some(key.clone()),
            ..AdminConfig::default()
        });
        add_reader(&state, "counter", "saman-ssp1126", json!({ "host": "192.168.1.50" }));
        let before = receipt_posture(&state);
        let reply = attest(&state, "counter", "saman-ssp1126", "purchase", &json!({ "mainAmount": 10000 }), before, json!({ "ok": true }));
        let claims = verify_hs256(reply["attestation"].as_str().expect("signed"), &key);
        assert_eq!((claims["provider"].as_str(), claims["providerKind"].as_str()), (Some("counter"), Some("saman-ssp1126")));
        let s = state.settings.get();
        assert_eq!(claims["posture"]["instanceDigests"]["counter"], json!(crate::posture::digest_of(&s, "counter")));
        assert_eq!(claims["posture"]["securityDigest"], json!(crate::posture::security_digest(&s)), "the active reader's, as before");
    }

    /// The check the README gives a receiver that accepted one reader by name.
    fn receiver_accepts(claims: &Value, name: &str, digest: &str) -> bool {
        claims["provider"] == name && claims["posture"]["instanceDigests"][name] == digest && claims["postureChanged"] == false
    }

    /// A receiver that recorded reader B (its name and fingerprint) can never take A's receipt
    /// for B's — even when the two readers are configured alike — and does take B's own.
    #[tokio::test]
    async fn one_readers_receipt_never_passes_as_anothers() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig { receipt_key: Some(key.clone()), ..AdminConfig::default() });
        let same = json!({ "transport": "serial", "path": "/dev/ttyUSB0" });
        add_reader(&state, "landau", "saman-ssp1126", same.clone());
        // A second reader can never share a terminal (validate refuses it), so build the settings
        // as a hand edit would; the receipt check must hold even then.
        let mut s = state.settings.get();
        s.providers.instances.push(crate::settings::ProviderInstance { id: "counter".into(), kind: "saman-ssp1126".into(), config: same });
        let (landau, counter) = (crate::posture::digest_of(&s, "landau"), crate::posture::digest_of(&s, "counter"));
        assert_ne!(landau, counter, "the name is part of a reader's fingerprint");

        let sign = |reader: &str| {
            let before = crate::posture::posture(&state.auth, &s);
            let reply = sign_receipt(&key, None, reader, "saman-ssp1126", "purchase", &json!({}), &before, &before, json!({ "ok": true }));
            verify_hs256(reply["attestation"].as_str().unwrap(), &key)
        };
        assert!(!receiver_accepts(&sign("counter"), "landau", &landau), "A's receipt passed as B's");
        assert!(receiver_accepts(&sign("landau"), "landau", &landau), "B's own receipt must pass");
    }

    /// Review L-4: the shop's own reader changed during a sale on another reader — that sale's
    /// receipt says nothing moved.
    #[tokio::test]
    async fn another_reader_changed_mid_sale_leaves_the_receipt_unmarked() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig { receipt_key: Some(key.clone()), ..AdminConfig::default() });
        let before = receipt_posture(&state);
        add_reader(&state, "counter", "saman-ssp1126", tcp("192.168.1.50"));
        let reply = attest(&state, "sandbox", "sandbox", "purchase", &json!({}), before, json!({ "ok": true }));
        let claims = verify_hs256(reply["attestation"].as_str().unwrap(), &key);
        assert_eq!(claims["postureChanged"], false);
    }

    /// Adding the shop's own reader leaves the device fingerprint a receiver recorded.
    #[tokio::test]
    async fn adding_a_reader_leaves_the_device_digest() {
        let state = test_state();
        let (_, before) = send(&state, "GET", "/api/v1/events", None, None).await;
        let (status, _) = send(&state, "POST", "/api/v1/providers", None, Some(json!({ "id": "counter", "kind": "saman-ssp1126" }))).await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, after) = send(&state, "GET", "/api/v1/events", None, None).await;
        assert_eq!(before["posture"]["securityDigest"], after["posture"]["securityDigest"]);
        assert!(after["posture"]["instanceDigests"]["counter"].is_string());
    }

    #[tokio::test]
    async fn an_ordinary_receipt_says_the_posture_did_not_move() {
        let key = ReceiptKey::generate(None).unwrap();
        let state = state_with_admin(AdminConfig {
            password_hash: Some(hash_password("secret-pw").unwrap()),
            receipt_key: Some(key.clone()),
            ..AdminConfig::default()
        });
        let (_, body) = send(&state, "POST", "/api/v1/providers/sandbox/functions/connectionTest/invoke", None, Some(json!({}))).await;
        let claims = verify_hs256(body["attestation"].as_str().unwrap(), &key);
        assert_eq!(claims["postureChanged"], false);
    }

    #[test]
    fn a_posture_that_moved_during_the_sale_is_flagged_and_the_earlier_one_signed() {
        let key = ReceiptKey::generate(None).unwrap();
        let before = crate::posture::Posture {
            password_set: true,
            unlocked: false,
            auto_lock_minutes: 15,
            security_digest: "sha256:before".into(),
            active_provider: "sandbox".into(),
            instance_digests: Default::default(),
        };
        let after = crate::posture::Posture { security_digest: "sha256:after".into(), ..before.clone() };
        let reply = sign_receipt(&key, None, "sandbox", "sandbox", "purchase", &json!({}), &before, &after, json!({ "responseCode": "00" }));
        let claims = verify_hs256(reply["attestation"].as_str().unwrap(), &key);
        assert_eq!(claims["postureChanged"], true);
        assert_eq!(claims["posture"]["securityDigest"], "sha256:before");
    }

    /// The desktop shell blocks on this before quitting.
    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_is_bounded_when_a_receiver_hangs() {
        let app = Router::new().route(
            "/hook",
            post(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                StatusCode::OK
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig { device_id: None, subscriptions: vec![subscription(&format!("http://{addr}/hook"))] },
            ..AdminConfig::default()
        });
        let started = std::time::Instant::now();
        crate::events::shutdown(&state, std::time::Duration::from_secs(1)).await;
        assert!(started.elapsed() < std::time::Duration::from_millis(2500), "took {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn the_first_retry_waits_five_seconds() {
        let state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig { device_id: None, subscriptions: vec![subscription("http://127.0.0.1:9/hook")] },
            ..AdminConfig::default()
        });
        state.events.emit(&state, crate::events::types::SECURITY_LOCKED, json!({}));
        let before = chrono::Utc::now().timestamp();
        state.events.deliver_due().await;
        let d = state.events.snapshot().pop().expect("kept for a retry");
        assert_eq!(d.attempts, 1);
        assert!((4..=7).contains(&(d.next_at - before)), "next attempt in {}s", d.next_at - before);
    }

    /// Emits run on request threads while the loop delivers; the outbox file must
    /// stay readable and complete whatever the interleaving.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_emits_leave_a_readable_complete_outbox() {
        let dir = std::env::temp_dir().join(format!("ledger-pos-race-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let outbox = dir.join("events-outbox.json");
        let mut state = state_with_admin(AdminConfig {
            events: crate::events::EventsConfig { device_id: None, subscriptions: vec![subscription("http://127.0.0.1:9/hook")] },
            ..AdminConfig::default()
        });
        state.events = Arc::new(crate::events::EventBus::new(Some(outbox.clone())));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let state = state.clone();
                std::thread::spawn(move || {
                    for _ in 0..15 {
                        state.events.emit(&state, crate::events::types::SECURITY_LOCKED, json!({}));
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let reloaded = crate::events::EventBus::new(Some(outbox.clone()));
        assert_eq!(reloaded.pending(), 120);
        assert!(!outbox.with_extension("json.invalid").exists());
    }
}

