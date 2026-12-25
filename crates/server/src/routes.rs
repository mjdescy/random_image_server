use std::collections::HashSet;

use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::Utc;
use random_image_core::auth::{
    generate_session_token, hash_password, validate_password, validate_username, verify_password,
};
use random_image_core::db::User;
use random_image_core::{order, Error as CoreError};
use tokio_util::io::ReaderStream;

use crate::assets::{APP_JS, STYLE_CSS};
use crate::error::AppError;
use crate::state::AppState;
use crate::templates::{admin_users_page, login_page, settings_page, setup_page, viewer_page};

/// Name of the session cookie.
pub(crate) const SESSION_COOKIE: &str = "ris_session";
/// Session lifetime in seconds when "Remember me" is selected (1 year).
pub(crate) const SESSION_REMEMBER_SECS: i64 = 365 * 24 * 60 * 60;
/// Session lifetime in seconds when "Remember me" is not selected (1 day).
pub(crate) const SESSION_UNREMEMBERED_SECS: i64 = 24 * 60 * 60;

/// Build the Axum router for the web application.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(viewer_get))
        .route("/setup", get(setup_get).post(setup_post))
        .route("/login", get(login_get).post(login_post))
        .route("/logout", post(logout_post))
        .route("/settings", get(settings_get).post(settings_post))
        .route("/admin/users", get(admin_users_get).post(admin_users_post))
        .route("/admin/users/{id}/delete", post(admin_user_delete_post))
        .route("/img/{id}", get(image_get))
        .route("/static/app.js", get(app_js_get))
        .route("/static/style.css", get(style_css_get))
        .route("/favicon.ico", get(favicon_get))
        .fallback(not_found)
        .with_state(state)
}

/// Authenticated user extracted from the session cookie.
pub(crate) struct CurrentUser(pub User);

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match current_user(state, &parts.headers)? {
            Some(user) => Ok(CurrentUser(user)),
            None => Err(AppError::Unauthorized),
        }
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for header_value in headers.get_all(header::COOKIE) {
        let Ok(raw) = header_value.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let part = part.trim();
            if let Some((key, value)) = part.split_once('=') {
                if key.trim() == name {
                    return Some(value.trim().to_string());
                }
            }
        }
    }
    None
}

fn current_user(state: &AppState, headers: &HeaderMap) -> Result<Option<User>, AppError> {
    let Some(token) = cookie_value(headers, SESSION_COOKIE) else {
        return Ok(None);
    };
    let now = Utc::now().timestamp();
    Ok(state.db.get_session_user(&token, now)?)
}

fn parse_form(body: &Bytes) -> Vec<(String, String)> {
    form_urlencoded::parse(body).into_owned().collect()
}

fn field<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn values(form: &[(String, String)], key: &str) -> Vec<String> {
    form.iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

fn redirect(location: &str) -> Response {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, location)
        .body(Body::empty())
        .expect("valid redirect response")
}

fn html(status: StatusCode, body: String) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(body))
        .expect("valid HTML response")
}

fn with_session_cookie(mut response: Response, token: &str, remember: bool) -> Response {
    // A remembered session gets a persistent cookie so the browser does not
    // ask for credentials again after it is closed or restarted. Without it,
    // the cookie is a browser-session cookie that disappears on close.
    let cookie = if remember {
        format!(
            "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_REMEMBER_SECS}"
        )
    } else {
        format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax")
    };
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn clear_session_cookie(mut response: Response) -> Response {
    let cookie = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn start_session(state: &AppState, user: &User, remember: bool) -> Result<Response, AppError> {
    let token = generate_session_token();
    let now = Utc::now().timestamp();
    let lifetime = if remember {
        SESSION_REMEMBER_SECS
    } else {
        SESSION_UNREMEMBERED_SECS
    };
    state.db.create_session(&token, user.id, now + lifetime)?;
    let _ = state.db.cleanup_expired_sessions(now);
    Ok(with_session_cookie(redirect("/"), &token, remember))
}

async fn viewer_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !state.db.has_admin()? {
        return Ok(redirect("/setup"));
    }
    let Some(user) = current_user(&state, &headers)? else {
        return Ok(redirect("/login"));
    };
    let order = state.db.ordered_image_ids(user.id)?;
    Ok(html(StatusCode::OK, viewer_page(&order, &user.fit_mode)))
}

async fn setup_get(State(state): State<AppState>) -> Result<Response, AppError> {
    if state.db.has_admin()? {
        return Ok(redirect("/login"));
    }
    Ok(html(StatusCode::OK, setup_page(None)))
}

async fn setup_post(State(state): State<AppState>, body: Bytes) -> Result<Response, AppError> {
    if state.db.has_admin()? {
        return Ok(redirect("/login"));
    }
    let form = parse_form(&body);
    let username = field(&form, "username").unwrap_or("").trim().to_string();
    let password = field(&form, "password").unwrap_or("").to_string();
    let confirm = field(&form, "confirm").unwrap_or("").to_string();
    let remember = field(&form, "remember").is_some();

    let validation = (|| -> Result<(), CoreError> {
        validate_username(&username)?;
        validate_password(&password)?;
        if password != confirm {
            return Err(CoreError::InvalidInput(
                "passwords do not match".to_string(),
            ));
        }
        Ok(())
    })();
    if let Err(err) = validation {
        return Ok(html(
            StatusCode::BAD_REQUEST,
            setup_page(Some(&err.to_string())),
        ));
    }

    let password_for_hash = password.clone();
    let hash = match tokio::task::spawn_blocking(move || hash_password(&password_for_hash)).await? {
        Ok(hash) => hash,
        Err(err) => {
            return Ok(html(
                StatusCode::INTERNAL_SERVER_ERROR,
                setup_page(Some(&format!("Could not hash password: {err}"))),
            ));
        }
    };

    let user = match state.db.create_admin_if_none(&username, &hash) {
        Ok(user) => user,
        Err(CoreError::Conflict(_)) => return Ok(redirect("/login")),
        Err(err) => return Err(err.into()),
    };
    // Images may already have been scanned before any account existed, so
    // create the new administrator's personal order immediately.
    order::regenerate_user_order(&state.db, user.id)?;
    start_session(&state, &user, remember)
}

async fn login_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !state.db.has_admin()? {
        return Ok(redirect("/setup"));
    }
    if current_user(&state, &headers)?.is_some() {
        return Ok(redirect("/"));
    }
    Ok(html(StatusCode::OK, login_page(None)))
}

async fn login_post(State(state): State<AppState>, body: Bytes) -> Result<Response, AppError> {
    if !state.db.has_admin()? {
        return Ok(redirect("/setup"));
    }
    let form = parse_form(&body);
    let username = field(&form, "username").unwrap_or("").trim().to_string();
    let password = field(&form, "password").unwrap_or("").to_string();
    let remember = field(&form, "remember").is_some();

    let Some((user, stored_hash)) = state.db.get_user_auth(&username)? else {
        return Ok(html(
            StatusCode::UNAUTHORIZED,
            login_page(Some("Invalid username or password.")),
        ));
    };
    let verify =
        tokio::task::spawn_blocking(move || verify_password(&password, &stored_hash)).await?;
    if !matches!(verify, Ok(true)) {
        return Ok(html(
            StatusCode::UNAUTHORIZED,
            login_page(Some("Invalid username or password.")),
        ));
    }
    start_session(&state, &user, remember)
}

async fn logout_post(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(token) = cookie_value(&headers, SESSION_COOKIE) {
        state.db.delete_session(&token)?;
    }
    Ok(clear_session_cookie(redirect("/login")))
}

async fn settings_get(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Response, AppError> {
    let disabled = state.db.disabled_libraries(user.0.id)?;
    let libraries = state.library_names();
    Ok(html(
        StatusCode::OK,
        settings_page(&user.0, &libraries, &disabled, None),
    ))
}

async fn settings_post(
    State(state): State<AppState>,
    user: CurrentUser,
    body: Bytes,
) -> Result<Response, AppError> {
    let form = parse_form(&body);
    let fit_mode = field(&form, "fit_mode").unwrap_or("contain");
    let libraries = state.library_names();
    let enabled: HashSet<String> = values(&form, "library").into_iter().collect();
    let disabled: Vec<String> = libraries
        .iter()
        .filter(|library| !enabled.contains(*library))
        .cloned()
        .collect();

    match order::update_user_settings(&state.db, user.0.id, fit_mode, &disabled) {
        Ok(_) => Ok(redirect("/settings")),
        Err(CoreError::InvalidInput(message)) => {
            let stored_disabled = state.db.disabled_libraries(user.0.id)?;
            Ok(html(
                StatusCode::BAD_REQUEST,
                settings_page(&user.0, &libraries, &stored_disabled, Some(&message)),
            ))
        }
        Err(err) => Err(err.into()),
    }
}

fn render_admin_page(
    state: &AppState,
    admin: &User,
    error: Option<&str>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let users = state.db.list_users()?;
    let admin_count = state.db.count_admins()?;
    Ok(html(
        status,
        admin_users_page(admin, &users, admin_count, error),
    ))
}

async fn admin_users_get(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Response, AppError> {
    if !user.0.is_admin {
        return Err(AppError::Forbidden);
    }
    render_admin_page(&state, &user.0, None, StatusCode::OK)
}

async fn admin_users_post(
    State(state): State<AppState>,
    user: CurrentUser,
    body: Bytes,
) -> Result<Response, AppError> {
    if !user.0.is_admin {
        return Err(AppError::Forbidden);
    }
    let form = parse_form(&body);
    let username = field(&form, "username").unwrap_or("").trim().to_string();
    let password = field(&form, "password").unwrap_or("").to_string();
    let is_admin = field(&form, "admin").is_some();

    let validation = (|| -> Result<(), CoreError> {
        validate_username(&username)?;
        validate_password(&password)?;
        Ok(())
    })();
    if let Err(err) = validation {
        return render_admin_page(
            &state,
            &user.0,
            Some(&err.to_string()),
            StatusCode::BAD_REQUEST,
        );
    }

    let password_for_hash = password.clone();
    let hash = match tokio::task::spawn_blocking(move || hash_password(&password_for_hash)).await? {
        Ok(hash) => hash,
        Err(err) => {
            return render_admin_page(
                &state,
                &user.0,
                Some(&format!("Could not hash password: {err}")),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };

    match state.db.create_user(&username, &hash, is_admin) {
        Ok(created) => {
            order::regenerate_user_order(&state.db, created.id)?;
            Ok(redirect("/admin/users"))
        }
        Err(CoreError::Conflict(message)) => {
            render_admin_page(&state, &user.0, Some(&message), StatusCode::BAD_REQUEST)
        }
        Err(err) => Err(err.into()),
    }
}

async fn admin_user_delete_post(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    if !user.0.is_admin {
        return Err(AppError::Forbidden);
    }
    if id == user.0.id {
        return render_admin_page(
            &state,
            &user.0,
            Some("You cannot delete your own account."),
            StatusCode::BAD_REQUEST,
        );
    }
    match state.db.delete_user(id) {
        Ok(true) => Ok(redirect("/admin/users")),
        Ok(false) => Err(AppError::NotFound),
        Err(CoreError::Conflict(message)) => {
            render_admin_page(&state, &user.0, Some(&message), StatusCode::BAD_REQUEST)
        }
        Err(err) => Err(err.into()),
    }
}

async fn image_get(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if current_user(&state, &headers)?.is_none() {
        return Err(AppError::Unauthorized);
    }
    let Some(record) = state.db.get_image(id)? else {
        return Err(AppError::NotFound);
    };

    let etag = format!("\"{}-{}\"", record.mtime, record.size);
    if let Some(if_none_match) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
    {
        if if_none_match.split(',').any(|tag| tag.trim() == etag) {
            return Ok(Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::ETAG, &etag)
                .header(header::CACHE_CONTROL, "private, max-age=3600")
                .body(Body::empty())
                .expect("valid 304 response"));
        }
    }

    let file = match tokio::fs::File::open(&record.path).await {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::NotFound);
        }
        Err(err) => {
            return Err(AppError::Internal(format!(
                "cannot open image '{}': {err}",
                record.path
            )));
        }
    };
    let metadata = file.metadata().await.map_err(|err| {
        AppError::Internal(format!(
            "cannot read image metadata '{}': {err}",
            record.path
        ))
    })?;
    let content_type = mime_guess::from_path(&record.path)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, metadata.len())
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(body)
        .map_err(|err| AppError::Internal(format!("cannot build image response: {err}")))
}

async fn app_js_get() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/javascript; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(APP_JS))
        .expect("valid static response")
}

async fn style_css_get() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/css; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(STYLE_CSS))
        .expect("valid static response")
}

async fn favicon_get() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Method, Request};
    use axum::response::Response;
    use http_body_util::BodyExt;
    use random_image_core::config::{Config, FolderConfig, LibraryConfig};
    use random_image_core::db::Database;
    use random_image_core::scan::sync_scan;
    use tower::ServiceExt;

    fn test_state() -> (AppState, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let images_dir = dir.path().join("images");
        std::fs::create_dir_all(&images_dir).unwrap();
        let config = Config {
            listen: "127.0.0.1:0".to_string(),
            database_path: dir.path().join("test.db").to_string_lossy().into_owned(),
            libraries: vec![LibraryConfig {
                name: "main".to_string(),
                paths: vec![FolderConfig {
                    path: images_dir.to_string_lossy().into_owned(),
                    recursive: true,
                }],
            }],
            daily_shuffle_time: "04:00".to_string(),
            rescan_interval_seconds: 3600,
            debounce_milliseconds: 50,
        };
        let db = Database::open_in_memory().unwrap();
        let state = AppState::new(config, db);
        (state, dir, images_dir)
    }

    fn request(
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: Option<&str>,
    ) -> Request<Body> {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        let body = match body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        builder.body(body).unwrap()
    }

    async fn send(app: &Router, request: Request<Body>) -> Response {
        app.clone().oneshot(request).await.unwrap()
    }

    async fn body_text(response: Response) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn session_cookie(response: &Response) -> String {
        let raw = response
            .headers()
            .get(header::SET_COOKIE)
            .expect("session cookie")
            .to_str()
            .unwrap();
        raw.split(';').next().unwrap().to_string()
    }

    fn location(response: &Response) -> &str {
        response
            .headers()
            .get(header::LOCATION)
            .expect("Location header")
            .to_str()
            .unwrap()
    }

    #[test]
    fn state_exposes_library_names() {
        let (state, _dir, _images) = test_state();
        assert_eq!(state.library_names(), vec!["main".to_string()]);
    }

    #[tokio::test]
    async fn setup_login_settings_images_and_admin_flow() {
        let (state, _dir, images_dir) = test_state();
        let app = build_router(state.clone());

        // Before setup, the viewer redirects to /setup.
        let response = send(&app, request(Method::GET, "/", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/setup");

        let response = send(&app, request(Method::GET, "/setup", None, None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response)
            .await
            .contains("Create administrator account"));

        // Mismatched passwords are rejected.
        let response = send(
            &app,
            request(
                Method::POST,
                "/setup",
                None,
                Some("username=admin&password=password123&confirm=different"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Create the administrator.
        let response = send(
            &app,
            request(
                Method::POST,
                "/setup",
                None,
                Some("username=admin&password=password123&confirm=password123"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/");
        let admin_cookie = session_cookie(&response);

        // Setup is disabled once the administrator exists.
        let response = send(&app, request(Method::GET, "/setup", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");

        // Viewer renders even with no images.
        let response = send(&app, request(Method::GET, "/", Some(&admin_cookie), None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("No images available."));

        // Add an image and scan.
        let image_path = images_dir.join("photo.png");
        std::fs::write(&image_path, b"fake png bytes").unwrap();
        let report = sync_scan(&state.db, &state.config).unwrap();
        assert_eq!(report.added, 1);

        let response = send(&app, request(Method::GET, "/", Some(&admin_cookie), None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("/img/1"));
        assert!(html.contains("window.__IMAGE_ORDER__ = [1];"));

        // Image requires authentication.
        let response = send(&app, request(Method::GET, "/img/1", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");

        // Image is served with content type and validators.
        let response = send(
            &app,
            request(Method::GET, "/img/1", Some(&admin_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let etag = response
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"fake png bytes");

        let mut conditional = request(Method::GET, "/img/1", Some(&admin_cookie), None);
        conditional
            .headers_mut()
            .insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        let response = send(&app, conditional).await;
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        let response = send(
            &app,
            request(Method::GET, "/img/999", Some(&admin_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        // Settings are per-user: switch to cover and disable the library.
        let response = send(
            &app,
            request(
                Method::POST,
                "/settings",
                Some(&admin_cookie),
                Some("fit_mode=cover"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let admin = state.db.get_user(1).unwrap().unwrap();
        assert_eq!(admin.fit_mode, "cover");
        assert_eq!(
            state.db.disabled_libraries(admin.id).unwrap(),
            vec!["main".to_string()]
        );

        let response = send(
            &app,
            request(Method::GET, "/settings", Some(&admin_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("value=\"cover\" selected"));
        assert!(!html.contains("value=\"main\" checked"));

        // Re-enable the library and use contain.
        let response = send(
            &app,
            request(
                Method::POST,
                "/settings",
                Some(&admin_cookie),
                Some("fit_mode=contain&library=main"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            state.db.disabled_libraries(admin.id).unwrap(),
            Vec::<String>::new()
        );

        // Invalid fit mode returns 400 and leaves settings untouched.
        let response = send(
            &app,
            request(
                Method::POST,
                "/settings",
                Some(&admin_cookie),
                Some("fit_mode=stretch&library=main"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Admin creates a regular user.
        let response = send(
            &app,
            request(Method::GET, "/admin/users", Some(&admin_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("Create user"));

        let response = send(
            &app,
            request(
                Method::POST,
                "/admin/users",
                Some(&admin_cookie),
                Some("username=alice&password=alicepass1"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/admin/users");
        let alice = state
            .db
            .get_user_auth("alice")
            .unwrap()
            .expect("alice exists")
            .0;
        assert!(!alice.is_admin);
        assert_eq!(state.db.ordered_image_ids(alice.id).unwrap(), vec![1]);

        // Duplicate user returns 400 with the page.
        let response = send(
            &app,
            request(
                Method::POST,
                "/admin/users",
                Some(&admin_cookie),
                Some("username=alice&password=alicepass1"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Wrong password fails, correct password logs alice in.
        let response = send(
            &app,
            request(
                Method::POST,
                "/login",
                None,
                Some("username=alice&password=wrongpassword"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = send(
            &app,
            request(
                Method::POST,
                "/login",
                None,
                Some("username=alice&password=alicepass1"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        // Without "Remember me" the cookie is a browser-session cookie.
        let cookie_header = response
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(!cookie_header.contains("Max-Age"));
        let alice_cookie = session_cookie(&response);

        // With "Remember me" the cookie persists for a year and the stored
        // session is valid long-term.
        let response = send(
            &app,
            request(
                Method::POST,
                "/login",
                None,
                Some("username=alice&password=alicepass1&remember=1"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let cookie_header = response
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(cookie_header.contains(&format!("Max-Age={SESSION_REMEMBER_SECS}")));
        let remembered_cookie = session_cookie(&response);
        let remembered_token = remembered_cookie.split_once('=').unwrap().1;
        let now = Utc::now().timestamp();
        assert!(state
            .db
            .get_session_user(remembered_token, now + 300 * 24 * 60 * 60)
            .unwrap()
            .is_some());
        assert!(state
            .db
            .get_session_user(remembered_token, now + 366 * 24 * 60 * 60)
            .unwrap()
            .is_none());

        // Non-admin cannot access user management.
        let response = send(
            &app,
            request(Method::GET, "/admin/users", Some(&alice_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        // Admin cannot delete themselves, but can delete alice.
        let response = send(
            &app,
            request(
                Method::POST,
                "/admin/users/1/delete",
                Some(&admin_cookie),
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = send(
            &app,
            request(
                Method::POST,
                &format!("/admin/users/{}/delete", alice.id),
                Some(&admin_cookie),
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(state.db.get_user(alice.id).unwrap().is_none());
        // Alice's session was deleted with the account.
        let response = send(&app, request(Method::GET, "/", Some(&alice_cookie), None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");

        // Logout clears the session.
        let response = send(
            &app,
            request(Method::POST, "/logout", Some(&admin_cookie), None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");
        let response = send(&app, request(Method::GET, "/", Some(&admin_cookie), None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");
    }

    #[tokio::test]
    async fn static_assets_and_not_found() {
        let (state, _dir, _images) = test_state();
        let app = build_router(state);

        let response = send(&app, request(Method::GET, "/static/app.js", None, None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let app_js = body_text(response).await;
        assert!(app_js.contains("ArrowRight"));
        assert!(app_js.contains("touchstart"));
        assert!(app_js.contains("gesturestart"));
        assert!(app_js.contains("touchDistance"));

        let response = send(&app, request(Method::GET, "/static/style.css", None, None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("object-fit"));

        let response = send(&app, request(Method::GET, "/favicon.ico", None, None)).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = send(&app, request(Method::GET, "/nope", None, None)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn admin_setup_gets_order_for_previously_scanned_images() {
        let (state, _dir, images_dir) = test_state();
        std::fs::write(images_dir.join("early.jpg"), b"early image").unwrap();
        sync_scan(&state.db, &state.config).unwrap();
        let app = build_router(state.clone());

        let response = send(
            &app,
            request(
                Method::POST,
                "/setup",
                None,
                Some("username=admin&password=password123&confirm=password123"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let cookie = session_cookie(&response);

        let response = send(&app, request(Method::GET, "/", Some(&cookie), None)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("/img/1"));
        assert!(html.contains("window.__IMAGE_ORDER__ = [1];"));
    }

    #[tokio::test]
    async fn unauthenticated_and_setup_paths() {
        let (state, _dir, _images) = test_state();
        let app = build_router(state);

        let response = send(&app, request(Method::GET, "/login", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/setup");

        let response = send(&app, request(Method::GET, "/settings", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");

        let response = send(&app, request(Method::GET, "/admin/users", None, None)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/login");

        // Invalid setup input renders the page again with an error.
        let response = send(
            &app,
            request(
                Method::POST,
                "/setup",
                None,
                Some("username=&password=short&confirm=short"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = body_text(response).await;
        assert!(text.contains("Create administrator account"));
        assert!(text.contains("class=\"error\""));
    }
}
