//! The portal port: the CIC portal for every account (admins and plain users), `/healthz` and
//! `/metrics`. It listens apart from the fleet port so it can stay private (localhost, a VPN, or
//! behind a TLS proxy) when the fleet port is public.
//!
//! Sessions are cookies (HttpOnly, SameSite=Strict; Secure with the `__Host-` prefix when the
//! portal is reached over TLS), with idle and absolute timeouts and a new session at every
//! sign-in, the same for admins and plain users. Every POST must carry this portal's own Origin.
//! Destructive actions (deleting an event or an account) ask for the password again.
//!
//! Cards reach the portal only on an event's Live page stream, to its members, as fleet-proto's
//! audiences give them on the fleet port (see [`crate::relay`]); every other page shows
//! structure and people only, and a server admin with no role in the event sees no cards. The
//! stream is the one long-lived GET: it refuses a foreign Origin, checks the session again
//! every tick, and ends with `closed`. Cards are never written; layouts hold ids and positions.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Form, FromRequestParts, Path, Query, RawQuery, State,
};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};
use futures_util::stream::{self, Stream};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::auth::{
    self, Flash, Refusal, decoy_hash, hash_password, normalize_username, password_problem,
    verify_password,
};
use crate::backup::write_backup;
use crate::events::{self, Actor, Event, EventDetails, EventState, JoinVia, Power, Seat, UnitKind};
use crate::html::{self, Shell, Times};
use crate::layouts::{self, Layout};
use crate::relay::{LiveLine, Relay, STREAM_EVERY, SubscribeRefusal, WatchRefusal};
use crate::token;
use crate::tz::{self, ClockStyle, TimePrefs};
use crate::users::{
    AccountFilter, CONNECT_MS, FIRST_CODE_MS, RESET_MS, ResetCode, User, UsersFile, Via,
    handle_or_username,
};

type Fields = HashMap<String, String>;

const CSS: &str = include_str!("../static/portal.css");
const JS: &str = include_str!("../static/portal.js");
const EMBLEM: &[u8] = include_bytes!("../../../assets/cic-emblem.png");
const MARK: &str = include_str!("../../../assets/cic-small-mark.svg");
const LIVE_CSS: &str = include_str!("../static/cic-live.css");
const LIVE_JS: &str = include_str!("../static/cic-live.js");
const UNIT_GRID_JS: &str = include_str!("../static/unit-grid.js");
const FEED_JS: &str = include_str!("../static/cic-feed.js");
const DASHBOARD_JS: &str = include_str!("../static/dashboard.js");
const GRIDSTACK_JS: &str = include_str!("../static/vendor/gridstack/gridstack-all.js");
const GRIDSTACK_CSS: &str = include_str!("../static/vendor/gridstack/gridstack.min.css");
const CSP: &str = "default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; \
                   connect-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";
/// The Live page alone may fetch from the portal (its feed and its layouts).
const LIVE_CSP: &str = "default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; \
                        connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";
const JS_TYPE: &str = "text/javascript; charset=utf-8";
const CSS_TYPE: &str = "text/css; charset=utf-8";

pub fn router(relay: Arc<Relay>) -> Router {
    Router::new()
        .merge(live_routes())
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/version", get(|| async { build_id() }))
        .route("/metrics", get(metrics))
        .route(
            "/static/portal.css",
            served("text/css; charset=utf-8", CSS.as_bytes()),
        )
        .route(
            "/static/portal.js",
            served("text/javascript; charset=utf-8", JS.as_bytes()),
        )
        .route(
            "/static/cic-live.css",
            served(CSS_TYPE, LIVE_CSS.as_bytes()),
        )
        .route("/static/cic-live.js", served(JS_TYPE, LIVE_JS.as_bytes()))
        .route(
            "/static/unit-grid.js",
            served(JS_TYPE, UNIT_GRID_JS.as_bytes()),
        )
        .route("/static/cic-feed.js", served(JS_TYPE, FEED_JS.as_bytes()))
        .route(
            "/static/dashboard.js",
            served(JS_TYPE, DASHBOARD_JS.as_bytes()),
        )
        .route(
            "/static/vendor/gridstack/gridstack-all.js",
            served(JS_TYPE, GRIDSTACK_JS.as_bytes()),
        )
        .route(
            "/static/vendor/gridstack/gridstack.min.css",
            served(CSS_TYPE, GRIDSTACK_CSS.as_bytes()),
        )
        .route("/static/cic-emblem.png", served("image/png", EMBLEM))
        .route(
            "/static/cic-small-mark.svg",
            served("image/svg+xml", MARK.as_bytes()),
        )
        .route("/favicon.ico", served("image/svg+xml", MARK.as_bytes()))
        .route("/setup", get(setup_page).post(setup_post))
        .route("/login", get(login_page).post(login_post))
        .route("/logout", post(logout))
        .route("/signup", get(signup_page).post(signup_post))
        .route("/choose-password", get(choose_page).post(choose_post))
        .route("/", get(home_page))
        .route("/join", post(join_post))
        .route("/events", post(event_create))
        .route("/events/{id}", get(event_page).post(event_post))
        .route("/events/{id}/live", get(live_page))
        .route("/templates", get(templates_page).post(templates_post))
        .route("/accounts", get(accounts_page).post(accounts_post))
        .route("/server", get(server_page).post(server_post))
        .route("/account", get(account_page).post(account_post))
        .merge(dev_routes())
        .layer(axum::middleware::map_response(security_headers))
        .with_state(relay)
}

/// The Live page's fixture feed, for development and tests: debug builds only.
#[cfg(debug_assertions)]
fn dev_routes() -> Router<Arc<Relay>> {
    const MOCK_JS: &str = include_str!("../static/dev/cic-feed-mock.js");
    const FIXTURE: &str = include_str!("../static/dev/live-fixture.json");
    Router::new()
        .route(
            "/static/dev/cic-feed-mock.js",
            served(JS_TYPE, MOCK_JS.as_bytes()),
        )
        .route(
            html::LIVE_FIXTURE,
            get(|_: Signed| async { ([(header::CONTENT_TYPE, "application/json")], FIXTURE) }),
        )
}

#[cfg(not(debug_assertions))]
fn dev_routes() -> Router<Arc<Relay>> {
    Router::new()
}

/// `?feed=mock` draws the fixture instead of the relay's feed, in debug builds only.
fn feed_of(q: &Fields) -> html::Feed {
    if cfg!(debug_assertions) && q.get("feed").is_some_and(|f| f == "mock") {
        html::Feed::Mock
    } else {
        html::Feed::Live
    }
}

/// Serves the portal, with each request's peer address (for rate limits and the proxy check).
pub async fn serve(listener: TcpListener, relay: Arc<Relay>) -> io::Result<()> {
    axum::serve(
        listener,
        router(relay).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

async fn security_headers(mut response: Response) -> Response {
    let h = response.headers_mut();
    let set = |h: &mut HeaderMap, name, value: &'static str| {
        h.entry(name).or_insert(HeaderValue::from_static(value));
    };
    set(h, header::CONTENT_SECURITY_POLICY, CSP);
    set(h, header::X_FRAME_OPTIONS, "DENY");
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Invite links carry a token in the path, so referrers never leave the portal. Not
    // `no-referrer`: with it browsers send `Origin: null` on form posts, which the Origin check
    // refuses.
    set(h, header::REFERRER_POLICY, "same-origin");
    set(h, header::CACHE_CONTROL, "no-store");
    response
}

/// The build's scripts, styles and images as one id: the pages carry it on every asset URL, so
/// a browser never runs a cached script from another build, and the Live page compares it with
/// `/version` to offer a reload after a deploy. A hash, not the git commit: images are built
/// without the repository.
pub fn build_id() -> &'static str {
    static ID: LazyLock<String> = LazyLock::new(|| {
        let parts: [&[u8]; 12] = [
            env!("CARGO_PKG_VERSION").as_bytes(),
            CSS.as_bytes(),
            JS.as_bytes(),
            EMBLEM,
            MARK.as_bytes(),
            LIVE_CSS.as_bytes(),
            LIVE_JS.as_bytes(),
            UNIT_GRID_JS.as_bytes(),
            FEED_JS.as_bytes(),
            DASHBOARD_JS.as_bytes(),
            GRIDSTACK_JS.as_bytes(),
            GRIDSTACK_CSS.as_bytes(),
        ];
        // FNV-1a, with a separator after each part.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in parts.iter().flat_map(|p| p.iter().chain(&[0xff])) {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    });
    &ID
}

/// A static file: cached for good under this build's `?v=`, revalidated under any other URL.
fn served<S: Clone + Send + Sync + 'static>(
    content_type: &'static str,
    body: &'static [u8],
) -> MethodRouter<S> {
    get(move |RawQuery(q): RawQuery| async move {
        let versioned = q.is_some_and(|q| q.strip_prefix("v=") == Some(build_id()));
        let cache = if versioned {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, cache),
            ],
            body,
        )
            .into_response()
    })
}

async fn metrics(State(relay): State<Arc<Relay>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        relay.metrics.render(),
    )
}

fn html_page(status: StatusCode, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

fn see_other(path: &str) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, path.to_owned())]).into_response()
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    (status, text).into_response()
}

/// What every portal request is checked with: where it really comes from, whether it came over
/// TLS, its host, and its session cookie.
pub struct Req {
    relay: Arc<Relay>,
    addr: IpAddr,
    https: bool,
    host: String,
    token: Option<String>,
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

impl Req {
    /// Cookies are `Secure`, with the `__Host-` prefix, whenever the portal is reached over TLS
    /// or is configured as behind a TLS proxy.
    fn secure(&self) -> bool {
        self.https || self.relay.config.admin.behind_tls_proxy
    }

    fn cookie_name(&self) -> &'static str {
        if self.secure() {
            "__Host-cic_session"
        } else {
            "cic_session"
        }
    }

    fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}", self.host)
    }

    fn set_cookie(&self, response: &mut Response, token: &str) {
        let value = format!(
            "{}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{}",
            self.cookie_name(),
            auth::ABSOLUTE_MS / 1000,
            if self.secure() { "; Secure" } else { "" }
        );
        if let Ok(v) = HeaderValue::from_str(&value) {
            response.headers_mut().append(header::SET_COOKIE, v);
        }
    }

    fn clear_cookie(&self, response: &mut Response) {
        let value = format!(
            "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{}",
            self.cookie_name(),
            if self.secure() { "; Secure" } else { "" }
        );
        if let Ok(v) = HeaderValue::from_str(&value) {
            response.headers_mut().append(header::SET_COOKIE, v);
        }
    }

    fn address(&self) -> String {
        self.addr.to_string()
    }
}

impl FromRequestParts<Arc<Relay>> for Req {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        relay: &Arc<Relay>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip());
        let h = &parts.headers;
        let admin = &relay.config.admin;
        let from_proxy = admin.trusted_proxy.is_some_and(|net| net.contains(peer));
        let forwarded = |name| header_str(h, name).filter(|_| from_proxy);
        let addr = forwarded("x-forwarded-for")
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(peer);
        let https = forwarded("x-forwarded-proto")
            .map_or(admin.behind_tls_proxy && from_proxy, |p| {
                p.eq_ignore_ascii_case("https")
            });
        let host = forwarded("x-forwarded-host")
            .or_else(|| header_str(h, "host"))
            .unwrap_or_default()
            .to_owned();
        let mut req = Self {
            relay: relay.clone(),
            addr,
            https,
            host,
            token: None,
        };
        let name = req.cookie_name();
        req.token = h
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|c| c.trim().split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.to_owned());
        // Every write must come from this portal's own pages.
        if parts.method != Method::GET && parts.method != Method::HEAD {
            let origin = header_str(h, "origin");
            if req.host.is_empty() || origin != Some(req.origin().as_str()) {
                return Err(plain(
                    StatusCode::FORBIDDEN,
                    "cross-origin request refused\n",
                ));
            }
        }
        Ok(req)
    }
}

/// The live session behind a request, if any: the user, the token, and whether it may only
/// choose a password.
fn session_of(req: &Req) -> Option<(User, String, bool)> {
    let now = req.relay.now_ms();
    let token = req.token.clone()?;
    let (user, choosing) = req.relay.auth().session(&token, now)?;
    Some((user, token, choosing))
}

fn to_login(req: &Req) -> Response {
    let mut r = see_other("/login");
    if req.token.is_some() {
        req.clear_cookie(&mut r);
    }
    r
}

/// A request from a signed-in user, admin or not. Without a live session it is sent to sign
/// in (or to set up the first admin); a session from a one-time code is sent to choose a
/// password first.
pub struct Signed {
    req: Req,
    user: User,
    token: String,
}

impl FromRequestParts<Arc<Relay>> for Signed {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        relay: &Arc<Relay>,
    ) -> Result<Self, Self::Rejection> {
        let req = Req::from_request_parts(parts, relay).await?;
        if relay.auth().needs_setup() {
            return Err(see_other("/setup"));
        }
        match session_of(&req) {
            Some((_, _, true)) => Err(see_other("/choose-password")),
            Some((user, token, false)) => Ok(Self { req, user, token }),
            None => Err(to_login(&req)),
        }
    }
}

/// A signed-in server admin. Anyone else is turned away.
pub struct Admin(Signed);

impl FromRequestParts<Arc<Relay>> for Admin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        relay: &Arc<Relay>,
    ) -> Result<Self, Self::Rejection> {
        let s = Signed::from_request_parts(parts, relay).await?;
        if s.user.admin {
            Ok(Self(s))
        } else {
            Err(plain(StatusCode::FORBIDDEN, "admins only\n"))
        }
    }
}

impl Signed {
    fn relay(&self) -> &Relay {
        &self.req.relay
    }

    fn actor(&self) -> Actor<'_> {
        Actor {
            user: &self.user.id,
            admin: self.user.admin,
        }
    }

    fn flash(&self, ok: bool, text: impl Into<String>) {
        self.flash_copy(ok, text, None);
    }

    fn flash_copy(&self, ok: bool, text: impl Into<String>, copy: Option<String>) {
        self.relay().auth().set_flash(
            &self.token,
            Flash {
                ok,
                text: text.into(),
                copy,
            },
        );
    }

    fn render(&self, title: &str, active: &str, body: &str) -> Response {
        let flash = self.relay().auth().take_flash(&self.token);
        let shell = Shell {
            title,
            user: Some(&self.user),
            active,
            flash,
            times: self.times(),
        };
        html_page(StatusCode::OK, html::page(&shell, body))
    }

    fn times(&self) -> Times {
        Times::of(&self.user.time)
    }

    /// How this user's typed times are read, for one form.
    fn local_input(&self, f: &Fields) -> Result<LocalInput, String> {
        LocalInput::new(&self.user.time, field(f, "tz"))
    }

    /// Redirects to `back` with the outcome as a note.
    fn done(&self, result: Result<String, String>, back: &str) -> Response {
        match result {
            Ok(text) => self.flash(true, text),
            Err(text) => self.flash(false, text),
        }
        see_other(back)
    }

    /// The user's password again, for a destructive action. Wrong answers count as failed
    /// sign-ins for the account.
    async fn confirm_password(&self, password: Option<&String>) -> bool {
        let now = self.relay().now_ms();
        let address = self.req.address();
        if !self
            .relay()
            .auth()
            .may_try(&self.user.username, &address, now)
        {
            return false;
        }
        let ok = check(
            password.cloned().unwrap_or_default(),
            self.user.hash.clone(),
        )
        .await;
        if !ok {
            self.relay()
                .auth()
                .failed(&self.user.username, &address, now);
        }
        ok
    }

    /// Signs this browser out, as after deleting the account or signing out everywhere.
    fn signed_out(&self) -> Response {
        let mut r = see_other("/login");
        self.req.clear_cookie(&mut r);
        r
    }
}

fn gate_page(title: &str, body: String, status: StatusCode) -> Response {
    let shell = Shell {
        title,
        user: None,
        active: "",
        flash: None,
        times: Times::default(),
    };
    html_page(status, html::page(&shell, &body))
}

async fn check(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or(false)
}

async fn hash(password: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

fn field<'a>(f: &'a Fields, name: &str) -> &'a str {
    f.get(name).map_or("", |v| v.as_str())
}

fn optional(f: &Fields, name: &str) -> Option<String> {
    Some(field(f, name).trim().to_owned()).filter(|v| !v.is_empty())
}

/// A new password and its confirmation from a form, checked.
fn new_password(f: &Fields) -> Result<String, String> {
    let password = field(f, "password");
    if let Some(problem) = password_problem(password) {
        return Err(problem);
    }
    if password != field(f, "confirm") {
        return Err("The two passwords differ.".to_owned());
    }
    Ok(password.to_owned())
}

/// A new username and password pair from a form, checked.
fn new_credentials(f: &Fields) -> Result<(String, String), String> {
    let username = normalize_username(field(f, "username"))
        .ok_or("A username is 3 to 32 of letters, digits, dots, dashes and underscores.")?;
    Ok((username, new_password(f)?))
}

/// A one-time code to hand over, and what is stored for it.
fn one_time_code(by: &str, now: i64, valid_ms: i64) -> Result<(String, ResetCode), String> {
    let code = token::code(3).map_err(|e| e.to_string())?;
    let reset = ResetCode {
        digest: token::digest(&token::normalize_code(&code)),
        by: by.to_owned(),
        created_ms: now,
        expires_ms: now + valid_ms,
    };
    Ok((code, reset))
}

// Setup, sign-in, sign-up and one-time codes.

async fn setup_page(req: Req) -> Response {
    let now = req.relay.now_ms();
    let auth = req.relay.auth();
    if !auth.needs_setup() {
        return see_other("/login");
    }
    let open = auth.setup_open(now);
    drop(auth);
    gate_page("Setup", html::setup(None, open), StatusCode::OK)
}

async fn setup_post(req: Req, Form(f): Form<Fields>) -> Response {
    let relay = req.relay.clone();
    let now = relay.now_ms();
    if !relay.auth().needs_setup() {
        return see_other("/login");
    }
    let refuse = |e: &str, status| gate_page("Setup", html::setup(Some(e), true), status);
    let (username, password) = match new_credentials(&f) {
        Ok(c) => c,
        Err(e) => return refuse(&e, StatusCode::BAD_REQUEST),
    };
    let taken = relay
        .auth()
        .take_setup_code(field(&f, "code"), &req.address(), now);
    match taken {
        Ok(()) => {}
        Err(Refusal::Limited) => {
            return refuse(
                "Too many attempts. Wait a while.",
                StatusCode::TOO_MANY_REQUESTS,
            );
        }
        Err(Refusal::Wrong) => {
            let open = relay.auth().setup_open(now);
            return gate_page(
                "Setup",
                html::setup(Some("That setup code is wrong or has expired."), open),
                StatusCode::FORBIDDEN,
            );
        }
    }
    let Ok(hashed) = hash(password).await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "could not hash\n");
    };
    let created = relay.update_users(|auth| {
        if !auth.needs_setup() {
            return Err("An admin already exists.".to_owned());
        }
        let mut user = auth
            .file
            .new_user(username, None, hashed, Via::Setup, now)?;
        user.admin = true;
        auth.file.users.push(user.clone());
        Ok(user)
    });
    let user = match created {
        Ok(u) => u,
        Err(e) => return gate_page("Setup", html::message("Setup", &e), StatusCode::CONFLICT),
    };
    tracing::info!("the first admin was created");
    sign_in(&req, &user, false, now, "/")
}

fn sign_in(req: &Req, user: &User, choosing: bool, now: i64, to: &str) -> Response {
    let token = req
        .relay
        .auth()
        .start_session(&user.id, req.token.as_deref(), choosing, now);
    match token {
        Ok(token) => {
            let mut r = see_other(to);
            req.set_cookie(&mut r, &token);
            r
        }
        Err(_) => plain(StatusCode::INTERNAL_SERVER_ERROR, "no randomness\n"),
    }
}

async fn login_page(req: Req) -> Response {
    if req.relay.auth().needs_setup() {
        return see_other("/setup");
    }
    gate_page("Sign in", html::login(None, ""), StatusCode::OK)
}

/// Signs in with a password, or during a reset window with the admin's one-time code, which
/// leads straight to choosing a new password. A reset clears the password, so until one is
/// chosen the code is the only way in.
async fn login_post(req: Req, Form(f): Form<Fields>) -> Response {
    let relay = req.relay.clone();
    let now = relay.now_ms();
    let typed = field(&f, "username");
    let username = normalize_username(typed).unwrap_or_else(|| typed.trim().to_ascii_lowercase());
    let address = req.address();
    let secret = field(&f, "password").to_owned();
    let (allowed, known) = {
        let mut auth = relay.auth();
        if auth.needs_setup() {
            return see_other("/setup");
        }
        (
            auth.may_try(&username, &address, now),
            auth.file.by_name(&username).cloned(),
        )
    };
    if !allowed {
        crate::metrics::add(&relay.metrics.logins_refused);
        return gate_page(
            "Sign in",
            html::login(
                Some("Too many failed attempts. Wait 15 minutes and try again."),
                typed,
            ),
            StatusCode::TOO_MANY_REQUESTS,
        );
    }
    if let Some(user) = known.as_ref().filter(|u| u.reset_live(now) && !u.revoked) {
        let spent = relay
            .update_users(|auth| Ok(auth.take_reset(&user.id, &secret, now)))
            .unwrap_or(false);
        if spent {
            relay.auth().succeeded(&username);
            crate::metrics::add(&relay.metrics.logins_ok);
            return sign_in(&req, user, true, now, "/choose-password");
        }
    }
    let stored = known
        .as_ref()
        .filter(|u| !u.hash.is_empty())
        .map_or_else(|| decoy_hash().to_owned(), |u| u.hash.clone());
    let good = check(secret, stored).await && known.as_ref().is_some_and(|u| !u.hash.is_empty());
    let Some(user) = known.filter(|_| good) else {
        relay.auth().failed(&username, &address, now);
        crate::metrics::add(&relay.metrics.logins_refused);
        return gate_page(
            "Sign in",
            html::login(Some("Wrong username or password."), typed),
            StatusCode::UNAUTHORIZED,
        );
    };
    if user.revoked {
        return gate_page(
            "Sign in",
            html::login(Some("This account is disabled. Ask an admin."), typed),
            StatusCode::FORBIDDEN,
        );
    }
    relay.auth().succeeded(&username);
    crate::metrics::add(&relay.metrics.logins_ok);
    sign_in(&req, &user, false, now, "/")
}

async fn logout(req: Req) -> Response {
    if let Some(t) = &req.token {
        req.relay.auth().end_session(t);
    }
    let mut r = see_other("/login");
    req.clear_cookie(&mut r);
    r
}

async fn choose_page(req: Req) -> Response {
    match session_of(&req) {
        Some((user, _, true)) => gate_page(
            "Choose a new password",
            html::choose_password(None, &user.username),
            StatusCode::OK,
        ),
        Some(_) => see_other("/"),
        None => to_login(&req),
    }
}

async fn choose_post(req: Req, Form(f): Form<Fields>) -> Response {
    let Some((user, token, true)) = session_of(&req) else {
        return see_other("/");
    };
    let refuse = |e: &str| {
        gate_page(
            "Choose a new password",
            html::choose_password(Some(e), &user.username),
            StatusCode::BAD_REQUEST,
        )
    };
    let password = match new_password(&f) {
        Ok(p) => p,
        Err(e) => return refuse(&e),
    };
    let Ok(hashed) = hash(password).await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "could not hash\n");
    };
    let saved = req.relay.update_users(|auth| {
        let u = auth.file.by_id_mut(&user.id).ok_or("No such account.")?;
        u.hash = hashed;
        auth.end_sessions_of(&user.id, Some(&token));
        auth.chosen(&token);
        Ok(())
    });
    match saved {
        Ok(()) => {
            req.relay.auth().set_flash(
                &token,
                Flash {
                    ok: true,
                    text: "Password saved. Welcome back.".to_owned(),
                    copy: None,
                },
            );
            see_other("/")
        }
        Err(e) => refuse(&e),
    }
}

async fn signup_page(req: Req) -> Response {
    if req.relay.auth().needs_setup() {
        return see_other("/setup");
    }
    gate_page("Sign up", html::signup(None, "", ""), StatusCode::OK)
}

/// Self sign-up with the CIC-wide code, or an event's code (which also signs the new user up
/// for that event). Wrong codes and new accounts are both limited per address, and the CIC
/// holds at most `max_accounts`.
async fn signup_post(req: Req, Form(f): Form<Fields>) -> Response {
    let relay = req.relay.clone();
    let now = relay.now_ms();
    let address = req.address();
    let typed_name = field(&f, "username");
    let typed_handle = field(&f, "handle");
    let refuse = |e: &str, status| {
        gate_page(
            "Sign up",
            html::signup(Some(e), typed_name, typed_handle),
            status,
        )
    };
    if relay.auth().needs_setup() {
        return see_other("/setup");
    }
    if let Err(e) = relay.auth().may_sign_up(&address, now) {
        return refuse(e, StatusCode::TOO_MANY_REQUESTS);
    }
    let (username, password) = match new_credentials(&f) {
        Ok(c) => c,
        Err(e) => return refuse(&e, StatusCode::BAD_REQUEST),
    };
    let code = field(&f, "code");
    let cic = relay.auth().file.cic_code.check(code);
    let via = match cic {
        Some(generation) => Via::CicCode { generation },
        None => match relay.events().by_code(code) {
            Some((event, generation)) => Via::EventCode { event, generation },
            None => {
                relay.auth().sign_up_failed(&address, now);
                return refuse("That code is not valid.", StatusCode::FORBIDDEN);
            }
        },
    };
    let Ok(hashed) = hash(password).await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "could not hash\n");
    };
    let max = relay.config.max_accounts;
    let made = relay.update_users(|auth| {
        if auth.file.users.len() >= max {
            return Err("This CIC is full. Ask an admin.".to_owned());
        }
        let handle = Some(typed_handle).filter(|h| !h.trim().is_empty());
        let user = auth
            .file
            .new_user(username, handle, hashed, via.clone(), now)?;
        if let Via::CicCode { generation } = via {
            auth.file.cic_code.count_admitted(generation);
        }
        auth.file.users.push(user.clone());
        auth.signed_up(&address, now);
        Ok(user)
    });
    let user = match made {
        Ok(u) => u,
        Err(e) => return refuse(&e, StatusCode::CONFLICT),
    };
    tracing::info!("a user signed up");
    let mut to = "/".to_owned();
    if let Via::EventCode { event, generation } = &user.via {
        let joined = relay.update_events(|file| {
            let ev = file.get_mut(event).ok_or("No such event.")?;
            let done = ev.sign_up(
                &user.id,
                None,
                JoinVia::Code {
                    generation: *generation,
                },
                &user.handle,
                now,
            )?;
            ev.code.count_admitted(*generation);
            Ok(done)
        });
        if joined.is_ok() {
            to = format!("/events/{event}");
        }
    }
    sign_in(&req, &user, false, now, &to)
}

/// A signed-in user signing up for an event with its code.
async fn join_post(s: Signed, Form(f): Form<Fields>) -> Response {
    let relay = s.relay();
    let now = relay.now_ms();
    let address = s.req.address();
    if let Err(e) = relay.auth().may_sign_up(&address, now) {
        return s.done(Err(e.to_owned()), "/");
    }
    let Some((event, generation)) = relay.events().by_code(field(&f, "code")) else {
        relay.auth().sign_up_failed(&address, now);
        return s.done(Err("That event code is not valid.".to_owned()), "/");
    };
    let joined = relay.update_events(|file| {
        let ev = file.get_mut(&event).ok_or("No such event.")?;
        let done = ev.sign_up(
            &s.user.id,
            None,
            JoinVia::Code { generation },
            &s.user.handle,
            now,
        )?;
        ev.code.count_admitted(generation);
        Ok(done)
    });
    s.done(joined, &format!("/events/{event}"))
}

// Events.

async fn home_page(s: Signed) -> Response {
    let body = {
        let events = s.relay().events();
        let auth = s.relay().auth();
        html::home(&html::HomeView {
            me: &s.user,
            users: &auth.file,
            events: &events,
            now_ms: s.relay().now_ms(),
            times: s.times(),
        })
    };
    s.render("Events", "events", &body)
}

/// Times typed into one form, read in the user's zone (or the browser's, with Auto), with the
/// notes any reading needed.
struct LocalInput {
    zone: jiff::tz::TimeZone,
    /// Auto, without a zone from the browser: times are read as UTC, and the user is told.
    utc_fallback: bool,
    notes: Vec<String>,
}

impl LocalInput {
    fn new(prefs: &TimePrefs, browser: &str) -> Result<Self, String> {
        let (zone, utc_fallback) = match (prefs.zone(), browser.trim()) {
            (Some(zone), _) => (zone, false),
            (None, "") => (jiff::tz::TimeZone::UTC, true),
            (None, name) => (
                tz::parse_zone(name).ok_or(
                    "Your browser reported a time zone this relay does not know. Choose your zone under Account.",
                )?,
                false,
            ),
        };
        Ok(Self {
            zone,
            utc_fallback,
            notes: Vec::new(),
        })
    }

    fn read(&mut self, text: &str, what: &str) -> Result<i64, String> {
        let read = tz::local_to_utc(text, &self.zone, what)?;
        if std::mem::take(&mut self.utc_fallback) {
            self.notes.push(
                "Your browser did not report its time zone, so the times were read as UTC."
                    .to_owned(),
            );
        }
        self.notes.extend(read.note);
        Ok(read.ms)
    }

    /// `text`, with the notes after it.
    fn with_notes(&self, text: &str) -> String {
        std::iter::once(text)
            .chain(self.notes.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn details(f: &Fields, input: &mut LocalInput) -> Result<EventDetails, String> {
    Ok(EventDetails {
        name: field(f, "name").to_owned(),
        description: field(f, "description").replace("\r\n", "\n"),
        start_ms: input.read(field(f, "start"), "start")?,
        length_hours: match optional(f, "length") {
            Some(text) => events::parse_length(&text)?,
            None => events::DEFAULT_LENGTH_HOURS,
        },
        listed: f.contains_key("listed"),
    })
}

async fn event_create(Admin(s): Admin, Form(f): Form<Fields>) -> Response {
    let now = s.relay().now_ms();
    if field(&f, "kind") == "always_on" {
        let made = s.relay().update_events(|file| {
            file.create_always_on(
                s.actor(),
                field(&f, "name"),
                &field(&f, "description").replace("\r\n", "\n"),
                f.contains_key("listed"),
                now,
            )
        });
        return match made {
            Ok(id) => {
                s.flash(
                    true,
                    "Always-on event created and open. Members join from the events list into its Org unit.",
                );
                see_other(&format!("/events/{id}"))
            }
            Err(e) => s.done(Err(e), "/"),
        };
    }
    let mut input = match s.local_input(&f) {
        Ok(i) => i,
        Err(e) => return s.done(Err(e), "/"),
    };
    let made =
        details(&f, &mut input).and_then(|d| s.relay().update_events(|file| file.create(&d, now)));
    match made {
        Ok(id) => {
            s.flash(
                true,
                input.with_notes("Event created as a draft. Set up its units, then open it."),
            );
            see_other(&format!("/events/{id}"))
        }
        Err(e) => s.done(Err(e), "/"),
    }
}

/// Whether `user` may see the event's page at all: anyone in it, an admin, or anyone who may
/// sign up for it from the list. Others are told it does not exist.
fn may_view(ev: &Event, s: &Signed) -> bool {
    ev.power(s.actor()) != Power::None
        || (ev.listed && ev.state == EventState::Open && !ev.is_banned(&s.user.id))
}

/// The prompt to rotate codes after a kick: for whoever runs the event, while `kicked` names
/// someone banned from it.
fn kick_prompt<'a>(
    s: &'a Signed,
    event: &Event,
    users: &'a UsersFile,
    q: &Fields,
) -> Option<html::KickPrompt<'a>> {
    if !event.runs_event(s.actor()) {
        return None;
    }
    let kicked = q.get("kicked")?;
    let ban = event.bans.iter().find(|b| &b.user == kicked)?;
    let user = users.by_id(&ban.user)?;
    Some(html::KickPrompt {
        user,
        banned_ms: ban.banned_ms,
        cic_code: s.user.admin.then_some(&users.cic_code),
    })
}

async fn event_page(s: Signed, Path(id): Path<String>, Query(q): Query<Fields>) -> Response {
    let body = {
        let events = s.relay().events();
        let auth = s.relay().auth();
        let Some(event) = events.get(&id).filter(|e| may_view(e, &s)) else {
            return plain(StatusCode::NOT_FOUND, "no such event\n");
        };
        let title = event.name.clone();
        let now = s.relay().now_ms();
        let connected = s.relay().fleet().connected_members(&id, &auth.file, now);
        let body = html::event(&html::EventView {
            event,
            users: &auth.file,
            me: &s.user,
            connected: &connected,
            now_ms: now,
            times: s.times(),
            keep_days: s.relay().config.ended_event_days,
            kicked: kick_prompt(&s, event, &auth.file, &q),
        });
        (title, body)
    };
    s.render(&body.0, "events", &body.1)
}

/// The event's Live board, for its members only: a server admin with no place in the event sees
/// no cards.
async fn live_page(s: Signed, Path(id): Path<String>, Query(q): Query<Fields>) -> Response {
    let page = {
        let events = s.relay().events();
        let Some(event) = events.get(&id).filter(|e| may_view(e, &s)) else {
            return plain(StatusCode::NOT_FOUND, "no such event\n");
        };
        if event.member(&s.user.id).is_none() {
            return plain(
                StatusCode::FORBIDDEN,
                "the live board is for the event's members\n",
            );
        }
        let body = html::live(&html::LiveView {
            event,
            me: &s.user,
            feed: feed_of(&q),
        });
        (format!("{} live", event.name), body)
    };
    let mut r = s.render(&page.0, "events", &page.1);
    r.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(LIVE_CSP),
    );
    r
}

/// The account a form names: a user id from a picker, or an exact username typed.
fn named_user(s: &Signed, f: &Fields) -> Result<User, String> {
    let auth = s.relay().auth();
    let found = match optional(f, "user") {
        Some(id) => auth.file.by_id(&id),
        None => optional(f, "username")
            .and_then(|n| normalize_username(&n))
            .and_then(|n| auth.file.by_name(&n)),
    };
    found
        .filter(|u| !u.revoked)
        .cloned()
        .ok_or_else(|| "No such user.".to_owned())
}

/// The rows of a batch seating form (`user_0`, `place_0`, ...). Rows left on "Choose member"
/// are skipped; any other problem names its row.
fn seat_rows(s: &Signed, f: &Fields) -> Result<Vec<(usize, User, String, Seat)>, String> {
    let auth = s.relay().auth();
    let mut rows = Vec::new();
    for i in 0..events::MAX_SEAT_ROWS {
        let Some(id) = optional(f, &format!("user_{i}")) else {
            continue;
        };
        let n = i + 1;
        let user = auth
            .file
            .by_id(&id)
            .filter(|u| !u.revoked)
            .ok_or_else(|| format!("Row {n}: no such user. Nobody was moved."))?;
        let (unit, seat) = field(f, &format!("place_{i}"))
            .split_once(':')
            .and_then(|(unit, seat)| Seat::parse(seat).map(|s| (unit.to_owned(), s)))
            .ok_or_else(|| {
                format!(
                    "Row {n} ({}): choose a seat. Nobody was moved.",
                    user.handle
                )
            })?;
        rows.push((n, user.clone(), unit, seat));
    }
    if rows.is_empty() {
        return Err(CHOOSE_MEMBER.to_owned());
    }
    Ok(rows)
}

const CHOOSE_MEMBER: &str = "Choose a member first; nobody was moved.";

/// A seat from a form, as `unit:seat`.
fn place(f: &Fields) -> Result<(String, Seat), String> {
    field(f, "place")
        .split_once(':')
        .and_then(|(unit, seat)| Seat::parse(seat).map(|s| (unit.to_owned(), s)))
        .ok_or_else(|| "Choose a seat.".to_owned())
}

/// One change to one event, from its page, checked against the actor's power there.
fn event_op(
    ev: &mut Event,
    s: &Signed,
    op: &str,
    f: &Fields,
    target: Option<&User>,
    input: &mut LocalInput,
    now: i64,
) -> Result<String, String> {
    let actor = s.actor();
    let me = &s.user;
    let target = || target.ok_or_else(|| "No such user.".to_owned());
    match op {
        "signup" => {
            if !may_view(ev, s) {
                return Err("No such event.".to_owned());
            }
            ev.sign_up(
                &me.id,
                optional(f, "unit").as_deref(),
                JoinVia::List,
                &me.handle,
                now,
            )
        }
        "choose" => ev.choose(&me.id, field(f, "unit"), &me.handle),
        "leave" => {
            if ev.admiral.as_deref() == Some(me.id.as_str()) {
                return Err("The admiral is replaced by an admin, not by leaving.".to_owned());
            }
            if ev.drop_member(&me.id) {
                Ok("You left the event.".to_owned())
            } else {
                Err("You are not signed up for this event.".to_owned())
            }
        }
        "unit_add" => {
            let kind = UnitKind::parse(field(f, "kind")).ok_or("Choose a kind of unit.")?;
            ev.add_unit(
                actor,
                kind,
                field(f, "name"),
                optional(f, "parent").as_deref(),
            )
            .map(|_| format!("{} added.", kind.label()))
        }
        "unit_rename" => ev.rename_unit(actor, field(f, "unit"), field(f, "name")),
        "unit_remove" => ev.remove_unit(actor, field(f, "unit")),
        "lead" => {
            if optional(f, "user").is_none() {
                return Err(CHOOSE_MEMBER.to_owned());
            }
            let user = target()?;
            ev.set_lead(actor, field(f, "unit"), Some(&user.id), &user.handle)
        }
        "unlead" => ev.set_lead(actor, field(f, "unit"), None, ""),
        "seat" => {
            if optional(f, "user").is_none() {
                return Err(CHOOSE_MEMBER.to_owned());
            }
            let (unit, seat) = place(f)?;
            let user = target()?;
            ev.seat(actor, &user.id, &unit, seat, &user.handle)
        }
        "unseat" => ev.unseat(actor, &target()?.id),
        "admiral" => {
            let user = optional(f, "user").map(|_| target()).transpose()?;
            ev.set_admiral(actor, user.map(|u| u.id.as_str()), now)
        }
        "add_user" => ev.add_member(actor, &target()?.id, now),
        "remove" => ev.remove(actor, &target()?.id, false, now),
        "kick" => ev.remove(actor, &target()?.id, true, now),
        "unban" => ev.lift_ban(actor, field(f, "user")),
        "open" => ev.set_state(actor, EventState::Open),
        "close" => ev.set_state(actor, EventState::Closed),
        "code_rotate" => ev.rotate_code(actor, now),
        "code_revoke" => ev.revoke_code(actor, now),
        "edit" => {
            if !me.admin {
                return Err("Only an admin edits the details.".to_owned());
            }
            let d = if ev.always_on {
                EventDetails {
                    name: field(f, "name").to_owned(),
                    description: field(f, "description").replace("\r\n", "\n"),
                    start_ms: ev.start_ms,
                    length_hours: ev.length_hours,
                    listed: f.contains_key("listed"),
                }
            } else {
                details(f, input)?
            };
            let problems = d.problems();
            if !problems.is_empty() {
                return Err(problems.join(" "));
            }
            ev.name = d.name.trim().to_owned();
            ev.description = d.description.trim().to_owned();
            ev.start_ms = d.start_ms;
            ev.length_hours = d.length_hours;
            ev.listed = d.listed;
            Ok(input.with_notes("Details saved."))
        }
        "repeat" => ev.set_repeat(actor, repeat(f, &me.id)?),
        _ => Err("Unknown action.".to_owned()),
    }
}

/// A repeat from the event page's form, or `None` to stop repeating.
fn repeat(f: &Fields, by: &str) -> Result<Option<events::Repeat>, String> {
    let number = |name: &str, what: &str| -> Result<u32, String> {
        field(f, name)
            .trim()
            .parse()
            .map_err(|_| format!("Enter the number of {what}."))
    };
    let every_days = match field(f, "every") {
        "none" | "" => return Ok(None),
        "day" => 1,
        "week" => 7,
        "2weeks" => 14,
        "days" => number("days", "days")?,
        _ => return Err("Choose how often it repeats.".to_owned()),
    };
    let times = match field(f, "ends") {
        "after" => Some(number("times", "times")?),
        _ => None,
    };
    Ok(Some(events::Repeat {
        every_days,
        times,
        nth: 1,
        keep_members: f.contains_key("keep_members"),
        by: by.to_owned(),
    }))
}

/// 1 to 64 of `A-Z a-z 0-9 _ -`, safe to put in a URL as it is.
fn is_plain_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The event's page, keeping the kick prompt for `kicked` when it names one.
fn event_back(id: &str, kicked: Option<&str>) -> String {
    match kicked.filter(|k| is_plain_id(k)) {
        Some(k) => format!("/events/{id}?kicked={k}"),
        None => format!("/events/{id}"),
    }
}

async fn event_post(s: Signed, Path(id): Path<String>, Form(f): Form<Fields>) -> Response {
    let now = s.relay().now_ms();
    let back = event_back(&id, f.get("kicked").map(String::as_str));
    let op = field(&f, "op");
    let visible = s.relay().events().get(&id).is_some_and(|e| may_view(e, &s));
    if !visible {
        return plain(StatusCode::NOT_FOUND, "no such event\n");
    }
    if op == "cic_code_rotate" {
        let result = if s.user.admin {
            rotate_cic_code(s.relay(), now)
        } else {
            Err("Only an admin rotates the CIC invite code.".to_owned())
        };
        return s.done(result, &back);
    }
    if op == "delete" {
        if !s.user.admin {
            return s.done(Err("Only an admin deletes events.".to_owned()), &back);
        }
        if !s.confirm_password(f.get("password")).await {
            return s.done(
                Err("Wrong password; nothing was deleted.".to_owned()),
                &back,
            );
        }
        let deleted = s.relay().update_events(|file| {
            if file.delete(&id) {
                Ok("Event deleted, with all its data.".to_owned())
            } else {
                Err("No such event.".to_owned())
            }
        });
        return s.done(deleted, "/");
    }
    if op == "template_save" {
        if !s.user.admin {
            return s.done(Err("Only an admin saves templates.".to_owned()), &back);
        }
        let Some(event) = s.relay().events().get(&id).cloned() else {
            return plain(StatusCode::NOT_FOUND, "no such event\n");
        };
        let saved = s.relay().update_templates(|file| {
            file.save(
                &event,
                field(&f, "template_name"),
                f.contains_key("keep_members"),
                &s.user.id,
                now,
            )
        });
        let result = saved.map(|_| "Saved as a template. Find it under Templates.".to_owned());
        return s.done(result, &back);
    }
    if op == "seat_batch" {
        let result = seat_rows(&s, &f).and_then(|rows| {
            s.relay().update_events(|file| {
                let ev = file.get_mut(&id).ok_or("No such event.")?;
                let rows: Vec<events::SeatRow> = rows
                    .iter()
                    .map(|(row, user, unit, seat)| events::SeatRow {
                        row: *row,
                        user: &user.id,
                        unit,
                        seat: *seat,
                        handle: &user.handle,
                    })
                    .collect();
                ev.seat_many(s.actor(), &rows)
            })
        });
        return s.done(result, &back);
    }
    let names_user = f.contains_key("user") || f.contains_key("username");
    let target = if names_user {
        named_user(&s, &f).ok()
    } else {
        None
    };
    let result = s.local_input(&f).and_then(|mut input| {
        s.relay().update_events(|file| {
            let ev = file.get_mut(&id).ok_or("No such event.")?;
            event_op(ev, &s, op, &f, target.as_ref(), &mut input, now)
        })
    });
    if op == "kick"
        && result.is_ok()
        && let Some(user) = &target
    {
        // A kicked account's key must be refused at the handshake, not after it.
        let _ = s.relay().update_users(|auth| {
            if let Some(u) = auth.file.by_id_mut(&user.id) {
                u.unbind();
            }
            Ok(())
        });
        s.relay().unbind(&user.id);
    }
    let from_list = field(&f, "from") == "list";
    let back = match (op, &result, &target) {
        ("leave", Ok(_), _) => "/".to_owned(),
        ("signup", _, _) if from_list => "/".to_owned(),
        // Nothing rotates by itself; the page after asks whoever kicked to rotate the codes.
        ("kick", Ok(_), Some(user)) => event_back(&id, Some(user.id.as_str())),
        _ => back,
    };
    s.done(result, &back)
}

// Templates (admins only).

async fn templates_page(Admin(s): Admin) -> Response {
    let body = {
        let templates = s.relay().templates().clone();
        let auth = s.relay().auth();
        html::templates(&html::TemplatesView {
            templates: &templates,
            users: &auth.file,
            now_ms: s.relay().now_ms(),
            times: s.times(),
        })
    };
    s.render("Templates", "templates", &body)
}

async fn templates_post(Admin(s): Admin, Form(f): Form<Fields>) -> Response {
    let relay = s.relay();
    let now = relay.now_ms();
    let id = field(&f, "template");
    match field(&f, "op") {
        "rename" => {
            let r = relay.update_templates(|file| file.rename(id, field(&f, "name")));
            s.done(r, "/templates")
        }
        "delete" => {
            let r = relay.update_templates(|file| file.delete(id));
            s.done(r, "/templates")
        }
        "create" => {
            let Some(template) = relay.templates().get(id).cloned() else {
                return s.done(Err("Choose a template.".to_owned()), "/templates");
            };
            let mut input = match s.local_input(&f) {
                Ok(i) => i,
                Err(e) => return s.done(Err(e), "/templates"),
            };
            let made = input.read(field(&f, "start"), "start").and_then(|start| {
                relay.update_events(|file| {
                    file.create_from(
                        &template.details(start),
                        &template.plan_for(&s.user.id),
                        EventState::Draft,
                        now,
                    )
                })
            });
            match made {
                Ok(event) => {
                    s.flash(
                        true,
                        input.with_notes(
                            "Event created as a draft from the template. Check it, then open it.",
                        ),
                    );
                    see_other(&format!("/events/{event}"))
                }
                Err(e) => s.done(Err(e), "/templates"),
            }
        }
        _ => s.done(Err("Unknown action.".to_owned()), "/templates"),
    }
}

// Accounts (admins only).

async fn accounts_page(Admin(s): Admin, Query(q): Query<Fields>) -> Response {
    let relay = s.relay();
    let filter = AccountFilter::from_query(|name| q.get(name).cloned());
    let body = {
        let events = relay.events();
        let auth = relay.auth();
        html::accounts(&html::AccountsView {
            users: &auth.file,
            events: &events,
            me: &s.user,
            signup_link: format!("{}/signup", s.req.origin()),
            max_accounts: relay.config.max_accounts,
            now_ms: relay.now_ms(),
            times: s.times(),
            filter: &filter,
        })
    };
    s.render("Accounts", "accounts", &body)
}

/// Ends everything an account has live: sessions, the Hardpoint binding and its connection.
fn cut_off(auth: &mut auth::Auth, id: &str) {
    auth.end_sessions_of(id, None);
    if let Some(u) = auth.file.by_id_mut(id) {
        u.unbind();
    }
}

async fn accounts_post(Admin(s): Admin, Form(f): Form<Fields>) -> Response {
    let relay = s.relay();
    let now = relay.now_ms();
    let id = field(&f, "id").to_owned();
    let me = s.user.id.clone();
    let op = field(&f, "op");
    // Every change that would leave no admin able to sign in is refused.
    let guard = |auth: &auth::Auth| -> Result<(), String> {
        let u = auth.file.by_id(&id).ok_or("No such account.")?;
        if u.id == me {
            return Err("Use your Account page for your own account.".to_owned());
        }
        if u.admin && !u.revoked && auth.file.live_admins() <= 1 {
            return Err("The last admin must stay.".to_owned());
        }
        Ok(())
    };
    let result = match op {
        "add" => {
            let Some(username) = normalize_username(field(&f, "username")) else {
                return s.done(
                    Err("A username is 3 to 32 of letters, digits, dots, dashes and underscores.".to_owned()),
                    "/accounts",
                );
            };
            let made = relay.update_users(|auth| {
                let mut user = auth.file.new_user(
                    username,
                    optional(&f, "handle").as_deref(),
                    String::new(),
                    Via::Admin { by: me.clone() },
                    now,
                )?;
                user.admin = f.contains_key("admin");
                let (code, reset) = one_time_code(&me, now, FIRST_CODE_MS)?;
                user.reset = Some(reset);
                let name = user.username.clone();
                auth.file.users.push(user);
                Ok((name, code))
            });
            match made {
                Ok((name, code)) => {
                    s.flash_copy(
                        true,
                        format!("{name} added. Pass on this one-time code: with their username on the sign-in page it lets them choose a password, once, within 24 hours. It is shown only now."),
                        Some(code),
                    );
                    return see_other("/accounts");
                }
                Err(e) => Err(e),
            }
        }
        "reset" => {
            if id == me {
                return s.done(
                    Err("Change your own password on your Account page.".to_owned()),
                    "/accounts",
                );
            }
            let made = relay.update_users(|auth| {
                let (code, reset) = one_time_code(&me, now, RESET_MS)?;
                let u = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                u.reset = Some(reset);
                u.hash.clear();
                let name = u.username.clone();
                cut_off(auth, &id);
                Ok((name, code))
            });
            match made {
                Ok((name, code)) => {
                    relay.unbind(&id);
                    s.flash_copy(
                        true,
                        format!("Reset {name}. Their old password no longer works, and their sessions and Hardpoint connection were ended. Pass on this one-time code: for 10 minutes, their username and this code on the sign-in page lead straight to choosing a new password. If it expires unused, reset again. It is shown only now."),
                        Some(code),
                    );
                    return see_other("/accounts");
                }
                Err(e) => Err(e),
            }
        }
        "revoke" => relay
            .update_users(|auth| {
                guard(auth)?;
                cut_off(auth, &id);
                let u = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                u.revoked = true;
                Ok(format!(
                    "{} revoked: signed out, Hardpoint disconnected, and sign-in refused until enabled.",
                    u.username
                ))
            })
            .inspect(|_| relay.unbind(&id)),
        "enable" => relay.update_users(|auth| {
            let u = auth.file.by_id_mut(&id).ok_or("No such account.")?;
            u.revoked = false;
            Ok(format!("{} can sign in again.", u.username))
        }),
        "admin" | "unadmin" => relay.update_users(|auth| {
            if op == "unadmin" {
                guard(auth)?;
            }
            let u = auth.file.by_id_mut(&id).ok_or("No such account.")?;
            u.admin = op == "admin";
            Ok(format!(
                "{} is {} a server admin.",
                u.username,
                if u.admin { "now" } else { "no longer" }
            ))
        }),
        "delete" => {
            if !s.confirm_password(f.get("password")).await {
                return s.done(
                    Err("Wrong password; nothing was deleted.".to_owned()),
                    "/accounts",
                );
            }
            delete_account(relay, &id, Some(&guard)).map(|name| format!("{name} deleted, and removed from every event."))
        }
        "code_rotate" => rotate_cic_code(relay, now),
        "code_revoke" => relay.update_users(|auth| {
            if auth.file.cic_code.revoke(now) {
                Ok("CIC sign-up code revoked. Nobody can sign up with it now.".to_owned())
            } else {
                Err("There is no live code.".to_owned())
            }
        }),
        _ => Err("Unknown action.".to_owned()),
    };
    s.done(result, "/accounts")
}

/// Makes a new CIC sign-up code; the one before it stops signing anyone up.
fn rotate_cic_code(relay: &Relay, now: i64) -> Result<String, String> {
    relay.update_users(|auth| {
        let code = auth.file.cic_code.rotate(now).map_err(|e| e.to_string())?;
        Ok(format!(
            "CIC sign-up code {code} made. Any earlier code no longer signs anyone up; nobody already known is affected."
        ))
    })
}

type Guard<'a> = &'a dyn Fn(&auth::Auth) -> Result<(), String>;

/// Deletes an account: out of every event first, then from the accounts. Returns its username.
fn delete_account(relay: &Relay, id: &str, guard: Option<Guard>) -> Result<String, String> {
    {
        let auth = relay.auth();
        if let Some(guard) = guard {
            guard(&auth)?;
        }
    }
    relay.update_events(|file| {
        file.drop_user(id);
        Ok(())
    })?;
    relay.update_templates(|file| {
        file.drop_user(id);
        Ok(())
    })?;
    let name = relay.update_users(|auth| {
        let name = auth
            .file
            .by_id(id)
            .map(|u| u.username.clone())
            .ok_or("No such account.")?;
        cut_off(auth, id);
        auth.file.users.retain(|u| u.id != id);
        Ok(name)
    })?;
    relay.unbind(id);
    Ok(name)
}

/// Makes `user` a new connection code, dropping the old binding and its live connection, and
/// flashes the `cic://` string once.
fn connect_code(s: &Signed, back: &str) -> Response {
    let relay = s.relay();
    let now = relay.now_ms();
    let id = s.user.id.clone();
    let made = relay.update_users(|auth| {
        let user = auth.file.by_id_mut(&id).ok_or("No such account.")?;
        if user.revoked {
            return Err("This account is disabled.".to_owned());
        }
        let token = user.issue_connect_code(now).map_err(|e| e.to_string())?;
        Ok(token)
    });
    let token = match made {
        Ok(t) => t,
        Err(e) => return s.done(Err(e), back),
    };
    relay.unbind(&id);
    let invite = crate::wire::connect_invite(
        &relay.config.hostname,
        relay.config.invite_port,
        &relay.public_key(),
        &token,
        relay
            .config
            .portal_url
            .clone()
            .or_else(|| crate::config::portal_url(&s.req.origin()))
            .as_deref(),
    );
    let zone = s.user.time.zone().unwrap_or(jiff::tz::TimeZone::UTC);
    let expires = format!(
        "{} ({})",
        tz::format(now + CONNECT_MS, &zone, s.user.time.clock),
        tz::name(&zone)
    );
    s.flash_copy(
        true,
        format!("Paste this into Hardpoint to connect it to CIC. It works once, until {expires}, and a new code cancels it. Any Hardpoint connected before is now unbound. It is shown only now."),
        Some(invite),
    );
    see_other(back)
}

// Server (admins only).

async fn server_page(Admin(s): Admin) -> Response {
    let relay = s.relay();
    let key = relay.public_key();
    let body = html::server(&html::ServerView {
        server_name: &relay.config.server_name,
        hostname: &relay.config.hostname,
        port: relay.config.invite_port,
        key: key.to_string(),
        fingerprint: key.fingerprint(),
        backup_dir: relay.config.backup_dir.display().to_string(),
    });
    s.render("Server", "server", &body)
}

async fn server_post(Admin(s): Admin, Form(f): Form<Fields>) -> Response {
    let relay = s.relay();
    if field(&f, "op") != "backup" {
        return s.done(Err("Unknown action.".to_owned()), "/server");
    }
    let dir = relay.config.backup_dir.clone();
    let name = relay.config.server_name.clone();
    let data = relay.config.data_dir.clone();
    let written = tokio::task::spawn_blocking(move || {
        let store = crate::store::Store::open(&data)?;
        write_backup(&store, &name, &dir, std::time::SystemTime::now())
    })
    .await
    .map_err(io::Error::other)
    .and_then(|r| r);
    let result = match written {
        Ok(path) => Ok(format!("Backup written: {}", path.display())),
        Err(e) => {
            tracing::error!("backup failed: {e}");
            Err("The backup could not be written; see the relay's log.".to_owned())
        }
    };
    s.done(result, "/server")
}

// The user's own account.

fn last_admin(s: &Signed) -> bool {
    s.user.admin && s.relay().auth().file.live_admins() <= 1
}

async fn account_page(s: Signed) -> Response {
    let body = html::account(&s.user, last_admin(&s), s.relay().now_ms());
    s.render("Account", "account", &body)
}

/// The time display settings from the Account form, checked.
fn time_prefs(f: &Fields) -> Result<TimePrefs, String> {
    let time_zone = match field(f, "time_zone").trim() {
        "" | "auto" => None,
        name => Some(
            tz::parse_zone(name)
                .as_ref()
                .map(tz::name)
                .ok_or("Choose a time zone from the list.")?
                .to_owned(),
        ),
    };
    let clock = ClockStyle::parse(field(f, "clock")).ok_or("Choose a 12 or 24 hour clock.")?;
    Ok(TimePrefs { time_zone, clock })
}

async fn account_post(s: Signed, Form(f): Form<Fields>) -> Response {
    let id = s.user.id.clone();
    match field(&f, "op") {
        "time" => {
            let saved = time_prefs(&f).and_then(|prefs| {
                s.relay().update_users(|auth| {
                    let user = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                    let text = match &prefs.time_zone {
                        Some(zone) => format!("Times are shown in {zone}."),
                        None => "Times are shown in this browser's zone.".to_owned(),
                    };
                    user.time = prefs;
                    Ok(text)
                })
            });
            s.done(saved, "/account")
        }
        "handle" => {
            let saved = handle_or_username(Some(field(&f, "handle")), "").and_then(|handle| {
                s.relay().update_users(|auth| {
                    if auth.file.handle_taken(&handle, Some(&id)) {
                        return Err("That handle is taken.".to_owned());
                    }
                    let user = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                    user.handle.clone_from(&handle);
                    Ok(format!("Your handle is {handle}."))
                })
            });
            s.done(saved, "/account")
        }
        "connect" => connect_code(&s, "/account"),
        "unbind" => {
            let saved = s
                .relay()
                .update_users(|auth| {
                    let user = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                    if user.unbind() {
                        Ok("Hardpoint disconnected and unbound. A new connection code is needed to connect again.".to_owned())
                    } else {
                        Err("No Hardpoint is connected.".to_owned())
                    }
                })
                .inspect(|_| s.relay().unbind(&id));
            s.done(saved, "/account")
        }
        "everywhere" => {
            s.relay().auth().end_sessions_of(&id, None);
            s.signed_out()
        }
        "delete" => {
            if last_admin(&s) {
                return s.done(
                    Err("You are the last admin, so this account cannot be deleted.".to_owned()),
                    "/account",
                );
            }
            if !s.confirm_password(f.get("password")).await {
                return s.done(
                    Err("Wrong password; nothing was deleted.".to_owned()),
                    "/account",
                );
            }
            match delete_account(s.relay(), &id, None) {
                Ok(_) => s.signed_out(),
                Err(e) => s.done(Err(e), "/account"),
            }
        }
        "password" => {
            if !s.confirm_password(f.get("current")).await {
                return s.done(Err("The current password is wrong.".to_owned()), "/account");
            }
            let password = match new_password(&f) {
                Ok(p) => p,
                Err(e) => return s.done(Err(e), "/account"),
            };
            let Ok(hashed) = hash(password).await else {
                return plain(StatusCode::INTERNAL_SERVER_ERROR, "could not hash\n");
            };
            let token = s.token.clone();
            let changed = s.relay().update_users(|auth| {
                let user = auth.file.by_id_mut(&id).ok_or("No such account.")?;
                user.hash = hashed;
                auth.end_sessions_of(&id, Some(&token));
                Ok("Password changed. Your other sessions were signed out.".to_owned())
            });
            s.done(changed, "/account")
        }
        _ => s.done(Err("Unknown action.".to_owned()), "/account"),
    }
}

// The Live page's stream, its subscription, and layouts.

/// The Live page's data routes. The page that uses them sets `connect-src 'self'` for itself.
fn live_routes() -> Router<Arc<Relay>> {
    Router::new()
        .route("/events/{id}/live/stream", get(live_stream))
        .route(
            "/events/{id}/live/subscribe",
            post(live_subscribe).layer(DefaultBodyLimit::max(SUBSCRIBE_BODY_BYTES)),
        )
        .route(
            "/events/{id}/layout",
            get(layout_get)
                .post(layout_own)
                .put(layout_own)
                .layer(DefaultBodyLimit::max(layouts::MAX_BODY_BYTES)),
        )
        .route(
            "/events/{id}/layout/default",
            post(layout_default)
                .put(layout_default)
                .layer(DefaultBodyLimit::max(layouts::MAX_BODY_BYTES)),
        )
}

/// A `subscribe` body is a fleet-proto Subscription, a list of field ids, and at most this.
const SUBSCRIBE_BODY_BYTES: usize = 4 * 1024;
const MAX_SUBSCRIBE_FIELDS: usize = 200;
/// An SSE comment this often keeps proxies from dropping a quiet stream.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// Told to a closed stream's browser, so one that would reconnect waits a day instead.
const NO_RETRY: Duration = Duration::from_secs(24 * 3600);

/// The user and session behind a Live page request; others are refused, not sent to sign in.
fn api_user(req: &Req) -> Result<(User, String), (StatusCode, &'static str)> {
    match session_of(req) {
        Some((user, token, false)) => Ok((user, token)),
        Some((_, _, true)) => Err((StatusCode::FORBIDDEN, "choose a password first\n")),
        None => Err((StatusCode::UNAUTHORIZED, "sign in first\n")),
    }
}

/// A GET from another site: an Origin that is not this portal's, or a cross-site fetch. A
/// same-origin `EventSource` may send no Origin at all, which is accepted.
fn foreign(req: &Req, h: &HeaderMap) -> bool {
    let origin = header_str(h, "origin").is_some_and(|o| req.host.is_empty() || o != req.origin());
    let site = header_str(h, "sec-fetch-site").is_some_and(|s| s != "same-origin" && s != "none");
    origin || site
}

fn json_response(status: StatusCode, value: &serde_json::Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

/// Ends its stream on the relay when the response is dropped (the page went, or `closed`).
struct Watching {
    relay: Arc<Relay>,
    id: u64,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.relay.unwatch(self.id);
    }
}

struct Feed {
    watching: Watching,
    killed: watch::Receiver<Option<String>>,
    every: tokio::time::Interval,
    lines: VecDeque<LiveLine>,
    done: bool,
}

fn closed_event(reason: &str) -> SseEvent {
    SseEvent::default()
        .event("closed")
        .data(serde_json::json!({ "reason": reason }).to_string())
        .retry(NO_RETRY)
}

/// The stream's events: what the relay has for it every [`STREAM_EVERY`], until it is closed.
fn feed(
    relay: Arc<Relay>,
    id: u64,
    killed: watch::Receiver<Option<String>>,
) -> impl Stream<Item = Result<SseEvent, Infallible>> {
    let mut every = tokio::time::interval(STREAM_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let start = Feed {
        watching: Watching { relay, id },
        killed,
        every,
        lines: VecDeque::new(),
        done: false,
    };
    stream::unfold(start, |mut f| async move {
        loop {
            if let Some(line) = f.lines.pop_front() {
                let event = SseEvent::default().event(line.event).data(line.data);
                return Some((Ok(event), f));
            }
            if f.done {
                return None;
            }
            let reason = f.killed.borrow().clone();
            if let Some(reason) = reason {
                f.done = true;
                return Some((Ok(closed_event(&reason)), f));
            }
            tokio::select! {
                changed = f.killed.changed() => {
                    if changed.is_err() && f.killed.borrow().is_none() {
                        f.done = true;
                        return Some((Ok(closed_event("the stream ended")), f));
                    }
                }
                _ = f.every.tick() => {
                    if let Some(lines) = f.watching.relay.flush_watch(f.watching.id) {
                        f.lines.extend(lines);
                    }
                }
            }
        }
    })
}

async fn live_stream(req: Req, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if foreign(&req, &headers) {
        return plain(StatusCode::FORBIDDEN, "cross-origin request refused\n");
    }
    let (user, token) = match api_user(&req) {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    let relay = req.relay.clone();
    let (stream, killed) = match relay.watch(&id, &user.id, &token, &req.address()) {
        Ok(w) => w,
        Err(WatchRefusal::NoSuchEvent) => return plain(StatusCode::NOT_FOUND, "no such event\n"),
        Err(WatchRefusal::NotAttachable) => {
            return plain(
                StatusCode::FORBIDDEN,
                "the live board is for the members of an open event\n",
            );
        }
        Err(WatchRefusal::TooMany) => {
            return plain(
                StatusCode::TOO_MANY_REQUESTS,
                "too many live streams open\n",
            );
        }
    };
    let mut r = Sse::new(feed(relay, stream, killed))
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE))
        .into_response();
    let h = r.headers_mut();
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscribeBody {
    fields: Vec<String>,
    /// The `stream` id from the snapshot; without it, every stream of this session on the
    /// event.
    #[serde(default)]
    stream: Option<serde_json::Value>,
}

async fn live_subscribe(req: Req, Path(id): Path<String>, body: Bytes) -> Response {
    let (user, token) = match api_user(&req) {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    let bad = || {
        plain(
            StatusCode::BAD_REQUEST,
            "a subscription is {\"fields\": [field ids], \"stream\": id}\n",
        )
    };
    let Ok(b) = serde_json::from_slice::<SubscribeBody>(&body) else {
        return bad();
    };
    let stream = match &b.stream {
        None => None,
        Some(serde_json::Value::String(s)) => match s.parse() {
            Ok(n) => Some(n),
            Err(_) => return bad(),
        },
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => return bad(),
        },
    };
    if b.fields.len() > MAX_SUBSCRIBE_FIELDS {
        return bad();
    }
    let subscription = fleet_proto::Subscription::of(b.fields.iter().map(String::as_str));
    match req
        .relay
        .subscribe_watch(&id, &user.id, &token, stream, &subscription)
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(SubscribeRefusal::NoStream) => plain(
            StatusCode::CONFLICT,
            "no live stream of yours is open on this event\n",
        ),
        Err(SubscribeRefusal::TooFast) => {
            plain(StatusCode::TOO_MANY_REQUESTS, "subscribing too fast\n")
        }
    }
}

/// Whether `user` may read `event`'s layouts (a member, or an admin), and may publish its
/// default (the admiral, or an admin). `None` when there is no such event.
fn layout_rights(relay: &Relay, event: &str, user: &User) -> Option<(bool, bool, bool)> {
    let events = relay.events();
    let ev = events.get(event)?;
    let member = ev.member(&user.id).is_some();
    let publisher = user.admin || ev.admiral.as_deref() == Some(user.id.as_str());
    Some((member, member || user.admin, publisher))
}

async fn layout_get(req: Req, Path(id): Path<String>) -> Response {
    let (user, _) = match api_user(&req) {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    match layout_rights(&req.relay, &id, &user) {
        None => return plain(StatusCode::NOT_FOUND, "no such event\n"),
        Some((_, false, _)) => return plain(StatusCode::FORBIDDEN, "not your event\n"),
        Some(_) => {}
    }
    let layouts = req.relay.layouts();
    json_response(
        StatusCode::OK,
        &serde_json::json!({
            "own": layouts.file.get(&id, Some(&user.id)),
            "eventDefault": layouts.file.get(&id, None),
        }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutBody {
    layout: Option<Layout>,
}

/// The layout a save carries, checked; `None` clears it.
fn read_layout(body: &[u8]) -> Result<Option<Layout>, (StatusCode, String)> {
    let mut b: LayoutBody = serde_json::from_slice(body).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "a save is {\"layout\": {schemaVersion, columns, rows, objects}} or {\"layout\": null}\n"
                .to_owned(),
        )
    })?;
    if let Some(layout) = &mut b.layout {
        layout.upgrade();
    }
    if let Some(problems) = b.layout.as_ref().map(Layout::problems)
        && !problems.is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("{}\n", problems.join("; ")),
        ));
    }
    Ok(b.layout)
}

fn layout_saved(result: Result<(), crate::relay::SaveRefusal>) -> Response {
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(crate::relay::SaveRefusal::TooFast) => plain(
            StatusCode::TOO_MANY_REQUESTS,
            "too many layout saves; try again in a minute\n",
        ),
        Err(crate::relay::SaveRefusal::NotWritten) => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the layout could not be saved\n",
        ),
    }
}

async fn layout_own(req: Req, Path(id): Path<String>, body: Bytes) -> Response {
    let (user, _) = match api_user(&req) {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    match layout_rights(&req.relay, &id, &user) {
        None => return plain(StatusCode::NOT_FOUND, "no such event\n"),
        Some((false, _, _)) => {
            return plain(
                StatusCode::FORBIDDEN,
                "layouts are for the event's members\n",
            );
        }
        Some(_) => {}
    }
    let layout = match read_layout(&body) {
        Ok(l) => l,
        Err(r) => return r.into_response(),
    };
    layout_saved(req.relay.save_layout(&id, Some(&user.id), &user.id, layout))
}

async fn layout_default(req: Req, Path(id): Path<String>, body: Bytes) -> Response {
    let (user, _) = match api_user(&req) {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    match layout_rights(&req.relay, &id, &user) {
        None => return plain(StatusCode::NOT_FOUND, "no such event\n"),
        Some((_, _, false)) => {
            return plain(
                StatusCode::FORBIDDEN,
                "only the admiral or an admin publishes the event default\n",
            );
        }
        Some(_) => {}
    }
    let layout = match read_layout(&body) {
        Ok(l) => l,
        Err(r) => return r.into_response(),
    };
    layout_saved(req.relay.save_layout(&id, None, &user.id, layout))
}
