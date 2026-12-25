//! Management API 路由、请求边界与认证 handler。

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_LENGTH, COOKIE, ORIGIN, RETRY_AFTER, SET_COOKIE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Version};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::assets;
use super::auth::{AuthError, AuthState, hash_password, validate_setup_credentials};
use super::config_api::ServiceHost;
use super::contract::{ErrorCode, ErrorEnvelope};
use super::query;
use super::query::ManagementQueryService;
use super::session::{SessionStore, SessionView, valid_token};
use crate::config::store::{ConfigStore, StoreError};

const MAX_JSON_BODY_BYTES: usize = 16 * 1024;
const MAX_URI_BYTES: usize = 4 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_REQUESTS: usize = 256;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// 保存、重载与手动资源刷新可能等待大体积远程规则集下载（最长 120 秒），需要更长的响应窗口；
/// 超时只结束 HTTP 响应，不中断已在独立任务中执行的写操作。
const CONFIG_WRITE_TIMEOUT: Duration = Duration::from_secs(130);
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_ATTEMPTS_PER_WINDOW: usize = 10;
const SETUP_ATTEMPTS_PER_WINDOW: usize = 5;
const MAX_ATTEMPT_KEYS: usize = 4096;

static REQUEST_ID_FALLBACK: AtomicU64 = AtomicU64::new(1);
static X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

#[derive(Clone)]
pub(crate) struct AuthServices {
    pub(crate) auth: Arc<AuthState>,
    pub(crate) sessions: Arc<SessionStore>,
    pub(crate) config_store: Arc<ConfigStore>,
    pub(crate) config_host: Option<Arc<ServiceHost>>,
    pub(crate) queries: Option<Arc<ManagementQueryService>>,
    pub(crate) events: Option<Arc<super::events::EventHub>>,
    pub(crate) diagnostics: Arc<super::diagnostics::DiagnosticsGuard>,
    pub(crate) public_origin: String,
    attempts: Arc<AttemptLimiter>,
}

impl AuthServices {
    pub(crate) fn new(
        auth: Arc<AuthState>,
        sessions: Arc<SessionStore>,
        config_store: Arc<ConfigStore>,
        public_origin: String,
        queries: Option<Arc<ManagementQueryService>>,
    ) -> Self {
        Self {
            auth,
            sessions,
            config_store,
            config_host: None,
            queries,
            events: None,
            diagnostics: Arc::new(super::diagnostics::DiagnosticsGuard::default()),
            public_origin,
            attempts: Arc::new(AttemptLimiter::default()),
        }
    }

    pub(crate) fn with_config_control(
        mut self,
        control: crate::service::ServiceControl,
        coordinator: Arc<crate::runtime::RuntimeCoordinator>,
    ) -> Self {
        self.config_host = Some(Arc::new(ServiceHost::new(control, coordinator)));
        self
    }

    pub(crate) fn with_events(mut self, events: Arc<super::events::EventHub>) -> Self {
        self.events = Some(events);
        self
    }
}

#[derive(Clone)]
pub(super) struct RequestId(pub(super) String);

#[derive(Default)]
struct AttemptLimiter {
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
}

impl AttemptLimiter {
    fn allow(&self, kind: &str, peer: IpAddr, username: &str, limit: usize) -> bool {
        let username_digest = Sha256::digest(username.trim().as_bytes());
        let key = format!("{kind}:{peer}:{username_digest:x}");
        let now = Instant::now();
        let Ok(mut attempts) = self.attempts.lock() else {
            return false;
        };
        attempts.retain(|_, values| {
            values.retain(|value| now.duration_since(*value) < ATTEMPT_WINDOW);
            !values.is_empty()
        });
        if attempts.len() >= MAX_ATTEMPT_KEYS && !attempts.contains_key(&key) {
            return false;
        }
        let values = attempts.entry(key).or_default();
        if values.len() >= limit {
            return false;
        }
        values.push(now);
        true
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsRequest {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct SetupStatus {
    state: &'static str,
}

struct BoundaryState {
    requests: Arc<tokio::sync::Semaphore>,
}

pub(crate) fn build_router(services: Arc<AuthServices>) -> Router {
    let protected = Router::new()
        .route("/api/v2/auth/session", get(get_session))
        .route("/api/v2/auth/change-password", post(post_change_password))
        .merge(query::routes())
        .merge(super::diagnostics::routes())
        .merge(super::config_api::routes())
        .merge(super::events::protected_routes())
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&services),
            require_session,
        ));
    let boundary = Arc::new(BoundaryState {
        requests: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS)),
    });

    Router::new()
        .route("/api/v2/auth/setup", get(get_setup).post(post_setup))
        .route("/api/v2/auth/login", post(post_login))
        .route("/api/v2/auth/refresh", post(post_refresh))
        .route("/api/v2/auth/logout", post(post_logout))
        .merge(super::events::upgrade_routes())
        .merge(protected)
        .fallback(fallback)
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY_BYTES))
        .layer(middleware::from_fn_with_state(boundary, request_boundary))
        .with_state(services)
}

async fn request_boundary(
    State(state): State<Arc<BoundaryState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = RequestId(new_request_id());
    request.extensions_mut().insert(request_id.clone());
    if request.version() != Version::HTTP_11 {
        return error_response(
            StatusCode::HTTP_VERSION_NOT_SUPPORTED,
            ErrorCode::HttpVersionNotSupported,
            "only HTTP/1.1 is supported",
            false,
            &request_id,
        );
    }
    if request
        .uri()
        .path_and_query()
        .is_some_and(|value| value.as_str().len() > MAX_URI_BYTES)
    {
        return error_response(
            StatusCode::URI_TOO_LONG,
            ErrorCode::UriTooLong,
            "request URI is too long",
            false,
            &request_id,
        );
    }
    if request.headers().len() > MAX_HEADER_COUNT
        || header_bytes(request.headers()) > MAX_HEADER_BYTES
    {
        return error_response(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            ErrorCode::HeadersTooLarge,
            "request headers are too large",
            false,
            &request_id,
        );
    }
    if request
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|value| value > request_body_limit(request.uri().path()))
    {
        if request.uri().path().starts_with("/api/v2/") {
            return v2_error_response(super::contract::ErrorCode::PayloadTooLarge, &request_id);
        }
        return error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            "request body is too large",
            false,
            &request_id,
        );
    }
    let Ok(_permit) = Arc::clone(&state.requests).try_acquire_owned() else {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "management request capacity is exhausted",
            true,
            &request_id,
        );
    };
    let is_api = request.uri().path().starts_with("/api/");
    let timeout = if is_config_write(request.uri().path()) {
        CONFIG_WRITE_TIMEOUT
    } else {
        REQUEST_TIMEOUT
    };
    let mut response = match tokio::time::timeout(timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => error_response(
            StatusCode::REQUEST_TIMEOUT,
            ErrorCode::RequestTimeout,
            "management request timed out",
            true,
            &request_id,
        ),
    };
    if is_api {
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
        if response.status() == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                axum::http::header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer"),
            );
        }
    }
    with_request_id(response, &request_id)
}

fn is_config_write(path: &str) -> bool {
    matches!(
        path,
        "/api/v2/config/save" | "/api/v2/config/reload" | "/api/v2/resources/refresh"
    )
}

fn request_body_limit(path: &str) -> usize {
    if path == "/api/v2/config/save"
        || (path.starts_with("/api/v2/hosts/") && path.ends_with("/content"))
    {
        super::contract::MAX_MUTATION_BYTES
    } else {
        MAX_JSON_BODY_BYTES
    }
}

async fn require_session(
    State(services): State<Arc<AuthServices>>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = request_id(&request);
    let Some(token) = session_token(request.headers()) else {
        return error_response(
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthRequired,
            "session required",
            false,
            &request_id,
        );
    };
    match services.sessions.lookup(&token) {
        Ok(Some(session)) => {
            request.extensions_mut().insert(session);
            next.run(request).await
        }
        Ok(None) => error_response(
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthRequired,
            "session required",
            false,
            &request_id,
        ),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::InternalError,
            "management service is unavailable",
            true,
            &request_id,
        ),
    }
}

async fn get_setup(
    State(services): State<Arc<AuthServices>>,
    Extension(_request_id): Extension<RequestId>,
) -> Response {
    let state = if services.auth.setup_required() {
        "required"
    } else {
        "ready"
    };
    (StatusCode::OK, Json(SetupStatus { state })).into_response()
}

async fn post_setup(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<CredentialsRequest>, JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Json(payload) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(&request_id),
    };
    let peer = peer.ip();
    if !services
        .attempts
        .allow("setup", peer, &payload.username, SETUP_ATTEMPTS_PER_WINDOW)
    {
        return rate_limited(&request_id);
    }
    let username = match validate_setup_credentials(&payload.username, &payload.password) {
        Ok(username) => username,
        Err(_) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidArgument,
                "username or password does not satisfy setup policy",
                false,
                &request_id,
            );
        }
    };
    if !services.auth.setup_required() {
        return error_response(
            StatusCode::CONFLICT,
            ErrorCode::SetupAlreadyCompleted,
            "WebUI setup has already completed",
            false,
            &request_id,
        );
    }

    let password = payload.password;
    let password_hash = match tokio::task::spawn_blocking(move || hash_password(&password)).await {
        Ok(Ok(hash)) => hash,
        _ => return internal_error(&request_id),
    };
    let users = match services
        .config_store
        .create_initial_user(&username, &password_hash)
        .await
    {
        Ok(users) => users,
        Err(error) => return config_store_error(error, &request_id),
    };
    // 首用户不切换 Runtime，也不撤销会话：直接替换认证状态。
    services.auth.replace(&users);
    issue_session(
        &services.sessions,
        username,
        StatusCode::CREATED,
        &request_id,
    )
}

async fn post_login(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<CredentialsRequest>, JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Json(payload) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(&request_id),
    };
    let peer = peer.ip();
    if !services
        .attempts
        .allow("login", peer, &payload.username, LOGIN_ATTEMPTS_PER_WINDOW)
    {
        return rate_limited(&request_id);
    }
    if services.auth.setup_required() {
        return error_response(
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthInvalidCredentials,
            "invalid credentials",
            false,
            &request_id,
        );
    }
    let auth = Arc::clone(&services.auth);
    let username = payload.username;
    let password = payload.password;
    match tokio::task::spawn_blocking(move || auth.authenticate(&username, &password)).await {
        Ok(Ok(username)) => {
            issue_session(&services.sessions, username, StatusCode::OK, &request_id)
        }
        Ok(Err(AuthError::InvalidCredentials)) => error_response(
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthInvalidCredentials,
            "invalid credentials",
            false,
            &request_id,
        ),
        _ => internal_error(&request_id),
    }
}

async fn post_logout(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) =
        validate_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    if let Some(token) = session_token(&headers) {
        services.sessions.revoke(&token);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Ok(value) = HeaderValue::from_str(&services.sessions.clear_cookie()) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

async fn get_session(Extension(session): Extension<SessionView>) -> Json<SessionView> {
    Json(session)
}

/// 管理员自助修改自身密码：校验当前密码后原子更新配置并撤销该用户的既有会话，重新签发当前会话。
async fn post_change_password(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    Extension(session): Extension<SessionView>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<Json<super::contract::ChangePasswordRequest>, JsonRejection>,
) -> Response {
    if let Some(response) =
        validate_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let Json(payload) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(&request_id),
    };
    let username = session.user.name.clone();
    if !services.attempts.allow(
        "change_password",
        peer.ip(),
        &username,
        SETUP_ATTEMPTS_PER_WINDOW,
    ) {
        return rate_limited(&request_id);
    }
    if validate_setup_credentials(&username, &payload.new_password).is_err() {
        return error_response(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidArgument,
            "new password does not satisfy password policy",
            false,
            &request_id,
        );
    }
    let auth = Arc::clone(&services.auth);
    let verify_user = username.clone();
    let current_password = payload.current_password;
    match tokio::task::spawn_blocking(move || auth.authenticate(&verify_user, &current_password))
        .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(AuthError::InvalidCredentials)) => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                ErrorCode::AuthInvalidCredentials,
                "invalid credentials",
                false,
                &request_id,
            );
        }
        _ => return internal_error(&request_id),
    }
    let new_password = payload.new_password;
    let password_hash =
        match tokio::task::spawn_blocking(move || hash_password(&new_password)).await {
            Ok(Ok(hash)) => hash,
            _ => return internal_error(&request_id),
        };
    let users = match services
        .config_store
        .update_user_password(&username, &password_hash)
        .await
    {
        Ok(users) => users,
        Err(error) => return config_store_error(error, &request_id),
    };
    services.auth.replace(&users);
    services.sessions.revoke_user(&username);
    issue_session(&services.sessions, username, StatusCode::OK, &request_id)
}

/// Cookie 只恢复访问凭据，不作为任何业务路由的鉴权后备。
async fn post_refresh(
    State(services): State<Arc<AuthServices>>,
    Extension(request_id): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) =
        validate_mutating_request(&headers, &services.public_origin, &request_id)
    {
        return response;
    }
    let refreshed = refresh_token(&headers, &services.sessions)
        .map(|token| services.sessions.refresh(&token))
        .transpose();
    match refreshed {
        Ok(Some(Some(view))) => Json(view).into_response(),
        Ok(_) => error_response(
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthRequired,
            "session required",
            false,
            &request_id,
        ),
        Err(_) => internal_error(&request_id),
    }
}

async fn fallback(request: Request<Body>) -> Response {
    if request.uri().path() == "/api" || request.uri().path().starts_with("/api/") {
        let request_id = request_id(&request);
        return error_response(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "API route was not found",
            false,
            &request_id,
        );
    }
    assets::fallback(request).await
}

pub(super) fn validate_mutating_request(
    headers: &HeaderMap,
    public_origin: &str,
    request_id: &RequestId,
) -> Option<Response> {
    if origin_is_allowed(headers, public_origin) {
        return None;
    }
    Some(error_response(
        StatusCode::BAD_REQUEST,
        ErrorCode::OriginRejected,
        "request origin was rejected",
        false,
        request_id,
    ))
}

pub(super) fn validate_v2_mutating_request(
    headers: &HeaderMap,
    public_origin: &str,
    request_id: &RequestId,
) -> Option<Response> {
    (!origin_is_allowed(headers, public_origin))
        .then(|| v2_error_response(super::contract::ErrorCode::Forbidden, request_id))
}

pub(super) fn origin_is_allowed(headers: &HeaderMap, public_origin: &str) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    let origin = origins.next().and_then(|value| value.to_str().ok());
    if origin != Some(public_origin) || origins.next().is_some() {
        return false;
    }
    let mut fetch_sites = headers.get_all("sec-fetch-site").iter();
    if fetch_sites
        .next()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("cross-site"))
        || fetch_sites.next().is_some()
    {
        return false;
    }
    true
}

pub(super) fn session_token(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") || !valid_token(token) {
        return None;
    }
    Some(token.to_owned())
}

fn refresh_token(headers: &HeaderMap, sessions: &SessionStore) -> Option<String> {
    let mut values = headers.get_all(COOKIE).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    sessions.token_from_header(value)
}

fn issue_session(
    sessions: &SessionStore,
    username: String,
    status: StatusCode,
    request_id: &RequestId,
) -> Response {
    let issued = match sessions.issue(username) {
        Ok(issued) => issued,
        Err(_) => return internal_error(request_id),
    };
    let cookie = match HeaderValue::from_str(&sessions.set_cookie(issued.token)) {
        Ok(cookie) => cookie,
        Err(_) => return internal_error(request_id),
    };
    let mut response = (status, Json(issued.view)).into_response();
    response.headers_mut().insert(SET_COOKIE, cookie);
    response
}

fn config_store_error(error: StoreError, request_id: &RequestId) -> Response {
    match error {
        StoreError::AlreadyInitialized => error_response(
            StatusCode::CONFLICT,
            ErrorCode::SetupAlreadyCompleted,
            "WebUI setup has already completed",
            false,
            request_id,
        ),
        StoreError::FileChanged(_) | StoreError::Busy => error_response(
            StatusCode::CONFLICT,
            ErrorCode::ConfigConflict,
            "configuration changed while setup was in progress",
            true,
            request_id,
        ),
        _ => internal_error(request_id),
    }
}

fn invalid_json(request_id: &RequestId) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        ErrorCode::InvalidArgument,
        "request body is invalid",
        false,
        request_id,
    )
}

pub(super) fn internal_error(request_id: &RequestId) -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::InternalError,
        "management service is unavailable",
        true,
        request_id,
    )
}

pub(super) fn v2_error_response(
    code: super::contract::ErrorCode,
    request_id: &RequestId,
) -> Response {
    v2_error_response_with_fields(code, Vec::new(), request_id)
}

/// 返回指定安全文案的 v2 错误响应（用于只读分析超时等需要区分写操作提示的接口）。
pub(super) fn v2_error_response_with_message(
    code: super::contract::ErrorCode,
    message: &str,
    request_id: &RequestId,
) -> Response {
    let status =
        StatusCode::from_u16(code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let retryable = matches!(
        code,
        ErrorCode::ServiceUnavailable | ErrorCode::RateLimited | ErrorCode::RequestTimeout
    );
    with_request_id(
        (
            status,
            Json(ErrorEnvelope {
                code,
                message: message.to_owned(),
                request_id: request_id.0.clone(),
                retryable,
                field_errors: Vec::new(),
                diagnostic: None,
                disk: None,
            }),
        )
            .into_response(),
        request_id,
    )
}

pub(super) fn v2_error_response_with_fields(
    code: super::contract::ErrorCode,
    field_errors: Vec<super::contract::FieldError>,
    request_id: &RequestId,
) -> Response {
    v2_error_response_detailed(
        super::errors::ManagementError {
            field_errors,
            ..code.into()
        },
        request_id,
    )
}

/// 所有 v2 错误共用同一安全诊断投影，不将底层 Error/Debug 内容发送给客户端。
pub(super) fn v2_error_response_detailed(
    error: super::errors::ManagementError,
    request_id: &RequestId,
) -> Response {
    let super::errors::ManagementError {
        code,
        field_errors,
        diagnostic,
        disk,
    } = error;
    let status =
        StatusCode::from_u16(code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = super::errors::default_message(&code);
    let retryable = matches!(code, ErrorCode::ServiceUnavailable | ErrorCode::RateLimited);
    if let Some(detail) = &diagnostic {
        tracing::warn!(event = "management_request_failed", request_id = %request_id.0,
            stage = %detail.stage, reason_code = %detail.code, "management_request_failed");
    }
    with_request_id(
        (
            status,
            Json(super::contract::ErrorEnvelope {
                code,
                request_id: request_id.0.clone(),
                message: message.to_owned(),
                retryable,
                field_errors,
                diagnostic: diagnostic.map(|detail| *detail),
                disk,
            }),
        )
            .into_response(),
        request_id,
    )
}

fn rate_limited(request_id: &RequestId) -> Response {
    let mut response = error_response(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
        "too many authentication attempts",
        true,
        request_id,
    );
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

fn error_response(
    status: StatusCode,
    code: ErrorCode,
    message: &'static str,
    retryable: bool,
    request_id: &RequestId,
) -> Response {
    with_request_id(
        (
            status,
            Json(ErrorEnvelope {
                code,
                message: message.to_owned(),
                request_id: request_id.0.clone(),
                retryable,
                field_errors: Vec::new(),
                diagnostic: None,
                disk: None,
            }),
        )
            .into_response(),
        request_id,
    )
}

fn with_request_id(mut response: Response, request_id: &RequestId) -> Response {
    if let Ok(value) = HeaderValue::from_str(&request_id.0) {
        response.headers_mut().insert(X_REQUEST_ID.clone(), value);
    }
    response
}

fn request_id(request: &Request) -> RequestId {
    request
        .extensions()
        .get::<RequestId>()
        .cloned()
        .unwrap_or_else(|| RequestId(new_request_id()))
}

fn new_request_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_ok() {
        return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let sequence = REQUEST_ID_FALLBACK.fetch_add(1, Ordering::Relaxed);
    format!("fallback-{timestamp:x}-{sequence:x}")
}

fn header_bytes(headers: &HeaderMap) -> usize {
    headers
        .iter()
        .map(|(name, value)| name.as_str().len().saturating_add(value.as_bytes().len()))
        .sum()
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::extract::ConnectInfo;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN, SET_COOKIE};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::{AuthServices, build_router};
    use crate::config::store::ConfigStore;
    use crate::config::{ConfigV2Loader, LoadOptions};
    use crate::management::ManagementRuntime;
    use crate::management::auth::AuthState;
    use crate::management::session::SessionStore;

    mod bearer;

    fn test_services() -> (Arc<AuthServices>, std::path::PathBuf, std::path::PathBuf) {
        let (source, work_path) = crate::config::test_support::portable_example();
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../_fluxdns/p1-management-auth")
            .join(work_path.file_name().unwrap());
        let source = source.replace(
            &work_path.to_string_lossy().replace('\\', "/"),
            &root.to_string_lossy().replace('\\', "/"),
        );
        std::fs::create_dir_all(&root).unwrap();
        let source_path = root.join("source.yaml");
        std::fs::write(&source_path, source.as_bytes()).unwrap();
        let auth = Arc::new(AuthState::new(&[]).unwrap());
        let sessions = Arc::new(SessionStore::new(false));
        let config_store = Arc::new(ConfigStore::open_for_test(&source_path));
        (
            Arc::new(AuthServices::new(
                auth,
                sessions,
                config_store,
                "http://127.0.0.1:8080".to_owned(),
                None,
            )),
            root,
            source_path,
        )
    }

    fn cleanup_test_root(root: &std::path::Path) {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../_fluxdns/p1-management-auth")
            .canonicalize()
            .unwrap();
        let root = root.canonicalize().unwrap();
        assert_eq!(root.parent(), Some(base.as_path()));
        std::fs::remove_dir_all(root).unwrap();
    }

    fn post(path: &str, body: &'static str) -> Request<Body> {
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, "http://127.0.0.1:8080")
            .body(Body::from(body))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(
            "127.0.0.1:42000".parse::<SocketAddr>().unwrap(),
        ));
        request
    }

    #[tokio::test]
    async fn business_authentication_uses_only_bearer_not_cookie_or_url_query() {
        let (services, root, _) = test_services();
        let app = build_router(Arc::clone(&services));
        let header_session = services.sessions.issue("header-admin".to_owned()).unwrap();
        let query_session = services.sessions.issue("query-admin".to_owned()).unwrap();
        let cookie = format!(
            "{}={}",
            services.sessions.cookie_name(),
            header_session.token
        );
        let authorization = format!("Bearer {}", header_session.view.access_token);
        for value in [
            None,
            Some(format!("Bearer {}", header_session.token)),
            Some("Basic invalid".to_owned()),
        ] {
            let mut request = Request::builder()
                .uri("/api/v2/auth/session")
                .header(COOKIE, &cookie);
            if let Some(value) = value {
                request = request.header(AUTHORIZATION, value);
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        for key in ["token", "access_token", "session_token", "fluxdns_session"] {
            let request = Request::builder()
                .uri(format!(
                    "/api/v2/auth/session?{key}={}",
                    query_session.view.access_token
                ))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["code"], "AUTH_REQUIRED");
            assert!(!body.to_string().contains(&query_session.token));
            assert!(!body.to_string().contains(&query_session.view.access_token));
        }

        let request = Request::builder()
            .uri(format!(
                "/api/v2/auth/session?token={}",
                query_session.view.access_token
            ))
            .header(AUTHORIZATION, &authorization)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["user"]["name"], "header-admin");
        assert!(body.get("token").is_none());
        assert!(!body.to_string().contains(&header_session.token));
        assert!(!body.to_string().contains(&query_session.token));
        assert!(!body.to_string().contains(&header_session.view.access_token));
        assert!(!body.to_string().contains(&query_session.view.access_token));

        // query 不能选择被注销的会话，也不能绕过已有 Origin 防护。
        let logout_path = format!("/api/v2/auth/logout?token={}", query_session.token);
        let mut request = post(&logout_path, "");
        request
            .headers_mut()
            .insert(AUTHORIZATION, authorization.parse().unwrap());
        request
            .headers_mut()
            .insert(ORIGIN, "https://foreign.example.test".parse().unwrap());
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            services
                .sessions
                .lookup(&header_session.view.access_token)
                .unwrap()
                .is_some()
        );
        let response = app.clone().oneshot(post(&logout_path, "")).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(
            services
                .sessions
                .lookup(&query_session.view.access_token)
                .unwrap()
                .is_some()
        );
        let mut request = post(&logout_path, "");
        request
            .headers_mut()
            .insert(AUTHORIZATION, authorization.parse().unwrap());
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(
            services
                .sessions
                .lookup(&header_session.view.access_token)
                .unwrap()
                .is_none()
        );
        assert!(
            services
                .sessions
                .lookup(&query_session.view.access_token)
                .unwrap()
                .is_some()
        );
        drop(services);
        cleanup_test_root(&root);
    }

    #[tokio::test]
    async fn setup_persists_hash_and_issues_separate_refresh_and_bearer_credentials() {
        let (services, root, source_path) = test_services();
        let runtime = ManagementRuntime::new(
            Arc::clone(&services.auth),
            Arc::clone(&services.sessions),
            None,
        );
        let app = build_router(Arc::clone(&services));

        let response = app
            .clone()
            .oneshot(post(
                "/api/v2/auth/setup",
                r#"{"username":"admin","password":"correct horse battery staple"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let set_cookie = response
            .headers()
            .get(SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let cookie = set_cookie.split(';').next().unwrap();
        let refresh_token = cookie.split_once('=').unwrap().1;
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let token = body["access_token"].as_str().unwrap();
        assert_eq!(body["token_type"], "Bearer");
        assert_ne!(token, refresh_token);
        assert!(!body.to_string().contains(refresh_token));
        let token = token.to_owned();
        let source = std::fs::read_to_string(&source_path).unwrap();
        assert!(source.contains("$argon2id$"));
        assert!(!source.contains("correct horse battery staple"));
        // 镜像与源文件一致；内存文档同步更新，Runtime 代次不变。
        let mirror = root.join("config.yaml");
        assert_eq!(std::fs::read_to_string(mirror).unwrap(), source);
        assert_eq!(services.config_store.current().text.as_ref(), source);
        assert_eq!(services.config_store.current().runtime_revision, 1);

        let loaded = ConfigV2Loader::new(LoadOptions::default().without_snapshot())
            .load_from_path(&source_path)
            .unwrap();
        // setup 已直接替换认证状态；同一用户列表随 Runtime 换代同步时不撤销会话。
        runtime.reconcile_users(&loaded.resolved.webui.users);
        assert!(services.sessions.lookup(&token).unwrap().is_some());

        let request = Request::builder()
            .uri("/api/v2/auth/session")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["user"]["name"], "admin");

        runtime.reconcile_users(&loaded.resolved.webui.users);
        assert!(services.sessions.lookup(&token).unwrap().is_some());

        let mut config = loaded.config;
        config.webui.users.push(crate::config::model::WebUiUserDto {
            name: "second".to_owned(),
            password_hash: config.webui.users[0].password_hash.clone(),
        });
        let users = crate::config::resolve::resolve_config_v2(
            &config,
            "users-added",
            &config.work.path.join("config.yaml"),
        )
        .unwrap()
        .resolved
        .webui
        .users
        .clone();
        runtime.reconcile_users(&users);
        assert!(services.sessions.lookup(&token).unwrap().is_none());
        let issued = services.sessions.issue("admin".to_owned()).unwrap();
        let reversed = users.iter().rev().cloned().collect::<Vec<_>>();
        runtime.reconcile_users(&reversed);
        assert!(
            services
                .sessions
                .lookup(&issued.view.access_token)
                .unwrap()
                .is_some()
        );
        config.webui.users[0].password_hash =
            super::super::auth::hash_password("a replacement test password").unwrap();
        let users = crate::config::resolve::resolve_config_v2(
            &config,
            "password-changed",
            &config.work.path.join("config.yaml"),
        )
        .unwrap()
        .resolved
        .webui
        .users
        .clone();
        runtime.reconcile_users(&users);
        assert!(
            services
                .sessions
                .lookup(&issued.view.access_token)
                .unwrap()
                .is_none()
        );

        cleanup_test_root(&root);
    }

    #[tokio::test]
    async fn unknown_api_never_falls_back_to_spa() {
        let (services, root, _) = test_services();
        let request = Request::builder()
            .uri("/api/v2/not-found")
            .body(Body::empty())
            .unwrap();
        let response = build_router(services).oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(CONTENT_TYPE).unwrap(),
            "application/json"
        );
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "NOT_FOUND");

        cleanup_test_root(&root);
    }

    #[tokio::test]
    async fn v2_field_errors_preserve_only_safe_dto_paths() {
        let request_id = super::RequestId("request-1".to_owned());
        let response = super::v2_error_response_with_fields(
            crate::management::contract::ErrorCode::InvalidArgument,
            vec![crate::management::contract::FieldError {
                path: "changes[0].change.value.rules[1].edns_client_subnet.custom_ip".to_owned(),
                code: crate::management::contract::ErrorCode::InvalidArgument,
            }],
            &request_id,
        );
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "INVALID_ARGUMENT");
        assert_eq!(body["message"], "请求参数或格式无效，请检查输入。");
        assert_eq!(
            body["field_errors"],
            serde_json::json!([{
                "path": "changes[0].change.value.rules[1].edns_client_subnet.custom_ip",
                "code": "INVALID_ARGUMENT"
            }])
        );
        assert!(!body.to_string().contains("192.0.2.0/99"));
    }

    #[tokio::test]
    async fn detailed_http_error_preserves_request_id_and_safe_diagnostic() {
        let response = super::v2_error_response_detailed(
            crate::management::errors::ManagementError {
                diagnostic: Some(Box::new(crate::diagnostics::Diagnostic::new(
                    "configuration",
                    "CONFIG_REFERENCE_MISSING",
                    "引用的上游不存在。",
                ))),
                ..crate::management::contract::ErrorCode::ValidationFailed.into()
            },
            &super::RequestId("diagnostic-request".to_owned()),
        );
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.headers()["x-request-id"], "diagnostic-request");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["request_id"], "diagnostic-request");
        assert_eq!(value["diagnostic"]["code"], "CONFIG_REFERENCE_MISSING");
        assert_eq!(value["diagnostic"]["message"], "引用的上游不存在。");
    }
}
