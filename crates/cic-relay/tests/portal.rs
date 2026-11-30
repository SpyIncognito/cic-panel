//! The portal over HTTP: the first-admin setup code, sign-in and its rate limits, the session
//! cookie and its timeouts, the Origin check, the migration from admins.json, sign-up with the
//! CIC-wide and event codes and its limits, accounts (add, reset, revoke, delete, never the
//! last admin), self-service, re-authentication for destructive actions, events and their units
//! and roles with the admin, admiral and commander powers, the backup button, and the Live board.

mod common;

use std::collections::BTreeSet;

use cic_relay::auth::{ABSOLUTE_MS, ACCOUNT_FAILURES, IDLE_MS, SETUP_CODE_MS};
use cic_relay::clock::MINUTE_MS;
use cic_relay::events::{EventState, Role, Seat};
use common::*;

fn token_of(p: &Portal) -> String {
    p.cookie.clone().unwrap()
}

#[tokio::test]
async fn the_setup_code_makes_the_first_admin_once() {
    let server = start().await;
    let mut p = Portal::new(&server);
    // Before any admin: everything leads to setup.
    let r = p.get("/").await;
    assert_eq!((r.status, r.location()), (303, Some("/setup")));
    assert_eq!(p.get("/login").await.location(), Some("/setup"));

    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    let page = p.get("/setup").await;
    assert_eq!(page.status, 200);
    assert!(
        !page.body.contains(&code),
        "the code is never shown on the page"
    );

    let wrong = p
        .post(
            "/setup",
            &[
                ("code", "AAAA-AAAA-AAAA-AAAA"),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(wrong.status, 403);
    let weak = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", "short"),
                ("confirm", "short"),
            ],
        )
        .await;
    assert_eq!(weak.status, 400);
    let ok = p
        .post(
            "/setup",
            &[
                ("code", &code.to_lowercase()),
                ("username", "Ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!((ok.status, ok.location()), (303, Some("/")));
    assert_eq!(p.get("/").await.status, 200);

    // Single use: the same code does nothing now, and setup is closed.
    let mut other = Portal::new(&server);
    let again = other
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "eve"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(again.location(), Some("/login"));
    assert_eq!(server.relay.auth().file.users.len(), 1);
    assert_eq!(server.relay.auth().file.users[0].username, "ops");
    assert!(
        server.relay.auth().file.users[0]
            .hash
            .starts_with("$argon2id$")
    );

    // The code was never written to the data folder.
    for entry in std::fs::read_dir(server.dir.path().join("data")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(
                !text.contains(&code),
                "{} holds the setup code",
                path.display()
            );
        }
    }
}

#[tokio::test]
async fn the_setup_code_expires_after_ten_minutes() {
    let server = start().await;
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    server.relay.clock.advance(SETUP_CODE_MS);
    let mut p = Portal::new(&server);
    let r = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(r.status, 403);
    assert!(r.body.contains("expired"));
    assert!(server.relay.auth().needs_setup());
}

#[tokio::test]
async fn sign_in_sign_out_and_a_new_session_each_time() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let setup_session = token_of(&admin);

    let wrong = admin
        .post(
            "/login",
            &[("username", "ops"), ("password", "not the password")],
        )
        .await;
    assert_eq!(wrong.status, 401);
    assert!(wrong.body.contains("Wrong username or password."));
    let unknown = admin
        .post("/login", &[("username", "nobody"), ("password", PASSWORD)])
        .await;
    assert_eq!(unknown.status, 401);
    assert!(unknown.body.contains("Wrong username or password."));

    let ok = admin
        .post("/login", &[("username", "OPS"), ("password", PASSWORD)])
        .await;
    assert_eq!((ok.status, ok.location()), (303, Some("/")));
    let new_session = token_of(&admin);
    assert_ne!(new_session, setup_session, "a new session at sign-in");
    let mut stale = Portal::new(&server);
    stale.cookie = Some(setup_session);
    assert_eq!(
        stale.get("/").await.location(),
        Some("/login"),
        "the old session ended"
    );

    assert_eq!(admin.get("/").await.status, 200);
    let out = admin.post("/logout", &[]).await;
    assert_eq!(out.location(), Some("/login"));
    assert!(
        out.cookies()
            .iter()
            .any(|c| c.starts_with("cic_session=;") && c.contains("Max-Age=0"))
    );
    let mut after = Portal::new(&server);
    after.cookie = Some(new_session);
    assert_eq!(after.get("/").await.location(), Some("/login"));
    assert!(
        server
            .relay
            .metrics
            .render()
            .contains("cic_logins_ok_total 1")
    );
}

#[tokio::test]
async fn sign_in_is_rate_limited_per_account() {
    let server = start().await;
    let _admin = first_admin(&server, "ops").await;
    let mut p = Portal::new(&server);
    for _ in 0..ACCOUNT_FAILURES {
        let r = p
            .post(
                "/login",
                &[("username", "ops"), ("password", "guess guess guess")],
            )
            .await;
        assert_eq!(r.status, 401);
    }
    // Locked: even the right password is refused for now.
    let r = p
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 429);
    assert!(r.session().is_none());
    // After the window it works.
    server.relay.clock.advance(15 * MINUTE_MS);
    let r = p
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 303);
}

#[tokio::test]
async fn sign_in_is_rate_limited_per_address() {
    let server = start().await;
    let _admin = first_admin(&server, "ops").await;
    let mut p = Portal::new(&server);
    for n in 0..cic_relay::auth::ADDRESS_FAILURES {
        let name = format!("user{n}");
        let r = p
            .post(
                "/login",
                &[
                    ("username", name.as_str()),
                    ("password", "guess guess guess"),
                ],
            )
            .await;
        assert_eq!(r.status, 401);
    }
    let r = p
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 429);
}

#[tokio::test]
async fn the_cookie_is_http_only_and_strict_on_plain_http() {
    let server = start().await;
    let mut p = Portal::new(&server);
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    let r = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    let cookie = r.cookies()[0].to_owned();
    assert!(cookie.starts_with("cic_session="), "{cookie}");
    for part in ["Path=/", "HttpOnly", "SameSite=Strict", "Max-Age=43200"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert!(
        !cookie.contains("Secure"),
        "plain HTTP without a TLS proxy: {cookie}"
    );
    let page = p.get("/").await;
    for (h, v) in [
        ("x-frame-options", "DENY"),
        ("referrer-policy", "same-origin"),
        ("cache-control", "no-store"),
    ] {
        assert_eq!(page.header(h), Some(v));
    }
    assert!(
        page.header("content-security-policy")
            .unwrap()
            .contains("default-src 'none'")
    );
}

#[tokio::test]
async fn behind_a_tls_proxy_the_cookie_is_secure_and_host_prefixed() {
    secure_behind_proxy("127.0.0.1").await;
}

#[tokio::test]
async fn a_trusted_proxy_network_is_believed_like_one_address() {
    secure_behind_proxy("127.0.0.0/8").await;
}

async fn secure_behind_proxy(trusted: &str) {
    let server = start_with(&format!(
        "\n[admin]\nbehind_tls_proxy = true\ntrusted_proxy = \"{trusted}\"\n"
    ))
    .await;
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    let mut p = Portal::new(&server);
    p.extra = vec![
        "X-Forwarded-Proto: https".to_owned(),
        "X-Forwarded-Host: cic.example.org".to_owned(),
        "X-Forwarded-For: 198.51.100.7".to_owned(),
    ];
    // The Origin must be the public https one.
    let plain_origin = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(plain_origin.status, 403);
    p.extra.push("Origin: https://cic.example.org".to_owned());
    let r = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(r.status, 303, "{r:?}");
    let cookie = r.cookies()[0].to_owned();
    assert!(cookie.starts_with("__Host-cic_session="), "{cookie}");
    for part in ["Path=/", "HttpOnly", "SameSite=Strict", "Secure"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert!(!cookie.contains("Domain"), "{cookie}");
    assert_eq!(p.get("/").await.status, 200);
}

#[tokio::test]
async fn forwarded_headers_are_ignored_from_anyone_but_the_proxy() {
    let server = start_with("\n[admin]\ntrusted_proxy = \"203.0.113.9\"\n").await;
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    let mut p = Portal::new(&server);
    p.extra = vec![
        "X-Forwarded-Proto: https".to_owned(),
        "X-Forwarded-Host: evil.example".to_owned(),
        "Origin: https://evil.example".to_owned(),
    ];
    let r = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", "ops"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(r.status, 403);
}

#[tokio::test]
async fn writes_need_the_portal_origin() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = [
        ("name", "Op"),
        ("start", "2026-11-22T20:00"),
        ("length", "3"),
    ];
    for origin in ["Origin: http://evil.example", "Origin: null"] {
        admin.extra = vec![origin.to_owned()];
        assert_eq!(admin.post("/events", &event).await.status, 403);
    }
    // No Origin at all.
    let cookie = admin.cookie.clone().unwrap();
    let r = http(
        server.admin,
        "POST",
        "/events",
        &[format!("Cookie: {cookie}")],
        &form(&event),
    )
    .await;
    assert_eq!(r.status, 403);
    admin.extra.clear();
    assert_eq!(admin.post("/events", &event).await.status, 303);
    assert_eq!(server.relay.events().events.len(), 1);
}

#[tokio::test]
async fn sessions_time_out_idle_and_absolute() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    server.relay.clock.advance(IDLE_MS - MINUTE_MS);
    assert_eq!(admin.get("/").await.status, 200);
    server.relay.clock.advance(IDLE_MS);
    assert_eq!(
        admin.get("/").await.location(),
        Some("/login"),
        "idle for 30 minutes"
    );

    admin
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    let mut used = 0;
    while used + 20 * MINUTE_MS < ABSOLUTE_MS {
        server.relay.clock.advance(20 * MINUTE_MS);
        used += 20 * MINUTE_MS;
        assert_eq!(admin.get("/").await.status, 200);
    }
    server.relay.clock.advance(ABSOLUTE_MS - used);
    assert_eq!(
        admin.get("/").await.location(),
        Some("/login"),
        "12 hours at most"
    );
}

#[tokio::test]
async fn changing_the_password_signs_out_other_sessions() {
    let server = start().await;
    let mut a = first_admin(&server, "ops").await;
    let mut b = Portal::new(&server);
    b.post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    let new = "a whole new password";
    let page = a
        .post_follow(
            "/account",
            &[
                ("op", "password"),
                ("current", "wrong wrong wrong"),
                ("password", new),
                ("confirm", new),
            ],
        )
        .await;
    assert!(page.body.contains("The current password is wrong."));
    let page = a
        .post_follow(
            "/account",
            &[
                ("op", "password"),
                ("current", PASSWORD),
                ("password", new),
                ("confirm", new),
            ],
        )
        .await;
    assert!(page.body.contains("Password changed."));
    assert_eq!(b.get("/").await.location(), Some("/login"));
    assert_eq!(a.get("/").await.status, 200);
    let r = b
        .post("/login", &[("username", "ops"), ("password", new)])
        .await;
    assert_eq!(r.status, 303);
}

#[tokio::test]
async fn the_backup_button_writes_a_backup() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    new_event(&mut admin, "Op", true).await;
    let page = admin.post_follow("/server", &[("op", "backup")]).await;
    assert!(page.body.contains("Backup written"), "{}", page.body);
    let backups: Vec<_> = std::fs::read_dir(server.dir.path().join("backups"))
        .unwrap()
        .collect();
    assert_eq!(backups.len(), 1);
    let path = backups[0].as_ref().unwrap().path();
    let copy: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(copy["files"]["events.json"]["events"].is_array());
    assert!(copy["files"]["users.json"]["users"].is_array());
}

#[tokio::test]
async fn the_keep_period_comes_from_the_config() {
    let server = start_with("ended_event_days = 2\n").await;
    let mut admin = first_admin(&server, "ops").await;
    let id = new_event(&mut admin, "Op", true).await;
    let end = server.relay.events().get(&id).unwrap().end_ms();
    server
        .relay
        .clock
        .set(end + 2 * cic_relay::clock::DAY_MS - 60_000);
    assert!(server.relay.clear_ended().is_empty());
    let page = admin.get(&format!("/events/{id}")).await;
    assert!(
        page.body.contains("data is deleted 2 days after the end"),
        "{}",
        page.body
    );
    server.relay.clock.advance(120_000);
    assert_eq!(server.relay.clear_ended(), std::slice::from_ref(&id));
}

#[tokio::test]
async fn ended_events_are_cleared_after_seven_days() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let id = new_event(&mut admin, "Op", true).await;
    // The event has a fixed date, so the clock is put just after its end, whatever today is.
    let end = server.relay.events().get(&id).unwrap().end_ms();
    server.relay.clock.set(end + 3_600_000);
    assert!(server.relay.clear_ended().is_empty());
    server
        .relay
        .clock
        .advance(cic_relay::events::KEEP_AFTER_END_MS);
    assert_eq!(server.relay.clear_ended(), std::slice::from_ref(&id));
    assert!(server.relay.events().get(&id).is_none());
    let saved = std::fs::read_to_string(server.dir.path().join("data/events.json")).unwrap();
    assert!(!saved.contains(&id), "deleted from disk, not marked");
}

#[tokio::test]
async fn static_assets_are_served_locally() {
    let server = start().await;
    for (path, kind) in [
        ("/static/portal.css", "text/css"),
        ("/static/portal.js", "text/javascript"),
        ("/static/cic-emblem.png", "image/png"),
        ("/static/cic-small-mark.svg", "image/svg+xml"),
    ] {
        let r = http(server.admin, "GET", path, &[], "").await;
        assert_eq!(r.status, 200, "{path}");
        assert!(
            r.header("content-type").unwrap().starts_with(kind),
            "{path}"
        );
    }
    let _admin = first_admin(&server, "ops").await;
    let page = Portal::new(&server).get("/login").await;
    assert!(
        !page.body.contains("http://") && !page.body.contains("https://"),
        "no external resources"
    );
}

/// After a deploy a browser must never run a cached script from the build before: every asset
/// URL carries this build's id, only those URLs are cached for long, and pages are not cached.
#[tokio::test]
async fn asset_urls_carry_the_build_and_only_they_are_cached() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Nightfall", true).await;
    let mut member = known_user(&server, "pilot").await;
    server.add(&event, &[&uid(&server, "pilot")]);
    let version = Portal::new(&server).get("/version").await;
    assert_eq!(version.status, 200);
    assert_eq!(version.header("cache-control"), Some("no-store"));
    let build = version.body;
    assert_eq!(build.len(), 16, "{build}");

    let mut urls = BTreeSet::new();
    for page in [
        Portal::new(&server).get("/login").await,
        member.get("/").await,
        member.get(&format!("/events/{event}")).await,
        member.get(&format!("/events/{event}/live")).await,
    ] {
        assert_eq!(page.status, 200);
        assert_eq!(page.header("cache-control"), Some("no-store"));
        for (at, _) in page.body.match_indices("/static/") {
            let url = &page.body[at..];
            let url = &url[..url.find('"').unwrap()];
            assert!(url.ends_with(&format!("?v={build}")), "{url}");
            urls.insert(url.to_owned());
        }
    }
    assert!(urls.len() >= 11, "{urls:?}");
    for url in &urls {
        let r = Portal::new(&server).get(url).await;
        assert_eq!(r.status, 200, "{url}");
        assert_eq!(
            r.header("cache-control"),
            Some("public, max-age=31536000, immutable"),
            "{url}"
        );
        let plain = url.split('?').next().unwrap();
        for other in [plain.to_owned(), format!("{plain}?v=0000000000000000")] {
            let r = Portal::new(&server).get(&other).await;
            assert_eq!(r.status, 200, "{other}");
            assert_eq!(r.header("cache-control"), Some("no-cache"), "{other}");
        }
    }
}

#[tokio::test]
async fn times_are_shown_and_read_in_the_admins_zone() {
    // 2026-11-22T20:30:00Z
    const MS: i64 = 1_795_379_400_000;
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let page = admin.get("/account").await;
    assert!(page.body.contains(r#"data-tz="auto" data-clock="24""#));
    assert!(page.body.contains(r#"<option value="auto" selected>"#));

    let set = |zone: &'static str, clock: &'static str| {
        [("op", "time"), ("time_zone", zone), ("clock", clock)]
    };
    let page = admin
        .post_follow("/account", &set("Mars/Olympus", "24"))
        .await;
    assert!(page.body.contains("Choose a time zone from the list."));
    let page = admin.post_follow("/account", &set("UTC", "13")).await;
    assert!(page.body.contains("Choose a 12 or 24 hour clock."));
    assert_eq!(server.relay.auth().file.users[0].time, Default::default());

    let page = admin
        .post_follow("/account", &set("America/Denver", "12"))
        .await;
    assert!(page.body.contains("Times are shown in America/Denver."));
    assert!(
        page.body
            .contains(r#"data-tz="America/Denver" data-clock="12""#)
    );
    assert!(
        page.body
            .contains(r#"<option value="America/Denver" selected>"#)
    );
    let saved = std::fs::read_to_string(server.dir.path().join("data/users.json")).unwrap();
    assert!(
        saved.contains(r#""timeZone": "America/Denver""#) && saved.contains(r#""clock": "12h""#),
        "{saved}"
    );

    // Typed times are read in Denver and stored as UTC; pages show them back in Denver.
    let made = admin
        .post(
            "/events",
            &[
                ("name", "Denver op"),
                ("start", "2026-11-22T13:30"),
                ("length", "3"),
                ("tz", "Europe/Berlin"),
            ],
        )
        .await;
    let path = made.location().unwrap().to_owned();
    let id = path.trim_start_matches("/events/").to_owned();
    let start_of = |s: &common::Server| s.relay.events().get(&id).unwrap().start_ms;
    assert_eq!(
        start_of(&server),
        MS,
        "a fixed zone wins over the browser's"
    );
    let list = admin.get("/").await;
    assert!(
        list.body
            .contains(r#"<time datetime="2026-11-22T20:30:00Z">22 Nov 2026, 1:30 pm MST</time>"#),
        "{}",
        list.body
    );
    let page = admin.get(&path).await;
    assert!(page.body.contains(r#"value="2026-11-22T13:30""#));
    assert!(page.body.contains("(America/Denver)"));

    let edit = |start: &'static str, length: &'static str| {
        [
            ("op", "edit"),
            ("name", "Denver op"),
            ("start", start),
            ("length", length),
        ]
    };
    let gap = admin
        .post_follow(&path, &edit("2026-03-08T02:30", "3"))
        .await;
    assert!(
        gap.body
            .contains("The start, 2026-03-08 02:30, does not exist in America/Denver"),
        "{}",
        gap.body
    );
    assert_eq!(start_of(&server), MS, "nothing changed");
    let twice = admin
        .post_follow(&path, &edit("2026-11-01T01:30", "1"))
        .await;
    assert!(twice.body.contains("Details saved."));
    assert!(twice.body.contains("happens twice in America/Denver"));
    let end = server.relay.events().get(&id).unwrap().end_ms();
    assert_eq!(cic_relay::tz::iso_utc(end), "2026-11-01T08:30:00Z");

    // Auto: the browser's zone from the form, else UTC, and the page says so.
    admin.post("/account", &set("auto", "24")).await;
    let auto = |tz: &'static str| {
        [
            ("op", "edit"),
            ("name", "Denver op"),
            ("start", "2026-11-22T21:30"),
            ("length", "3"),
            ("tz", tz),
        ]
    };
    let page = admin.post_follow(&path, &auto("Europe/Berlin")).await;
    assert!(page.body.contains("Details saved."));
    assert_eq!(start_of(&server), MS);
    assert!(page.body.contains(r#"data-utc="2026-11-22T20:30:00Z""#));
    assert!(
        page.body
            .contains("this browser did not report its time zone")
    );
    let page = admin.post_follow(&path, &auto("")).await;
    assert!(page.body.contains("so the times were read as UTC"));
    assert_eq!(start_of(&server), MS + 3_600_000);
    let page = admin.post_follow(&path, &auto("Bogus/Zone")).await;
    assert!(page.body.contains("a time zone this relay does not know"));
    assert_eq!(start_of(&server), MS + 3_600_000);
}

// Helpers for the account model.

fn uid(server: &common::Server, username: &str) -> String {
    server
        .relay
        .auth()
        .file
        .by_name(username)
        .unwrap()
        .id
        .clone()
}

/// A new event made by `admin` and opened; returns its id.
async fn new_event(admin: &mut Portal, name: &str, listed: bool) -> String {
    let mut fields = vec![
        ("name", name),
        ("start", "2026-11-22T20:00"),
        ("length", "3"),
    ];
    if listed {
        fields.push(("listed", "on"));
    }
    let made = admin.post("/events", &fields).await;
    let path = made.location().unwrap().to_owned();
    admin.post(&path, &[("op", "open")]).await;
    path.trim_start_matches("/events/").to_owned()
}

/// The live CIC-wide code, made by `admin` if there is none.
async fn cic_code(server: &common::Server, admin: &mut Portal) -> String {
    if server.relay.auth().file.cic_code.current().is_none() {
        admin.post("/accounts", &[("op", "code_rotate")]).await;
    }
    server
        .relay
        .auth()
        .file
        .cic_code
        .current()
        .unwrap()
        .code
        .clone()
}

fn signup_form<'a>(code: &'a str, username: &'a str) -> [(&'a str, &'a str); 5] {
    [
        ("code", code),
        ("username", username),
        ("handle", ""),
        ("password", PASSWORD),
        ("confirm", PASSWORD),
    ]
}

/// A user signed up with `code`, signed in.
async fn sign_up(server: &common::Server, code: &str, username: &str) -> Portal {
    let mut p = Portal::new(server);
    let r = p.post("/signup", &signup_form(code, username)).await;
    assert_eq!(r.status, 303, "{r:?}");
    p
}

/// A known user made directly in the store (sign-up from one address is limited per hour),
/// signed in.
async fn known_user(server: &common::Server, username: &str) -> Portal {
    let hash = cic_relay::auth::hash_password(PASSWORD).unwrap();
    let now = server.relay.now_ms();
    server
        .relay
        .update_users(|auth| {
            let u = auth.file.new_user(
                username.to_owned(),
                None,
                hash,
                cic_relay::users::Via::Setup,
                now,
            )?;
            auth.file.users.push(u);
            Ok(())
        })
        .unwrap();
    let mut p = Portal::new(server);
    let r = p
        .post("/login", &[("username", username), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 303);
    p
}

/// The one-time code shown in a page's copy box.
fn shown_code(page: &common::Http) -> String {
    let at = page
        .body
        .find(r#"id="flash-copy""#)
        .expect("a code is shown");
    let rest = &page.body[at..];
    let value = &rest[rest.find("value=\"").unwrap() + 7..];
    value[..value.find('"').unwrap()].to_owned()
}

#[tokio::test]
async fn admins_json_migrates_into_users_and_old_events_are_archived() {
    let server = start_from("", |data| {
        std::fs::copy(
            "tests/fixtures/admins-before-accounts.json",
            data.join("admins.json"),
        )
        .unwrap();
        std::fs::copy(
            "tests/fixtures/events-before-accounts.json",
            data.join("events.json"),
        )
        .unwrap();
    })
    .await;
    let data = server.dir.path().join("data");
    assert!(!data.join("admins.json").exists());
    assert!(data.join("admins.json.migrated").exists());
    assert!(data.join("events.json.migrated").exists());
    let users: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("users.json")).unwrap()).unwrap();
    assert_eq!(users["schemaVersion"], 2);
    let ops = &users["users"][0];
    assert_eq!(ops["id"], "a-k7qm", "the same id");
    assert_eq!(ops["admin"], true);
    assert_eq!(ops["via"]["kind"], "migrated");
    assert_eq!(ops["time"]["timeZone"], "America/Denver");
    assert_eq!(ops["time"]["clock"], "12h");
    assert_eq!(users["users"][1]["id"], "a-2hxp");
    assert_eq!(users["users"][1]["admin"], true);
    assert!(
        server.relay.events().events.is_empty(),
        "the store starts empty"
    );
    let events = std::fs::read_to_string(data.join("events.json")).unwrap();
    assert!(!events.contains("e-t3st"));
    assert!(
        std::fs::read_to_string(data.join("events.json.migrated"))
            .unwrap()
            .contains("e-t3st")
    );

    // No setup: the migrated admin signs in with the old password, and keeps their zone.
    let mut p = Portal::new(&server);
    assert_eq!(p.get("/setup").await.location(), Some("/login"));
    let r = p
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    assert_eq!((r.status, r.location()), (303, Some("/")));
    let page = p.get("/accounts").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains(r#"data-tz="America/Denver" data-clock="12""#)
    );
    assert!(page.body.contains("admin from before accounts"));
}

#[tokio::test]
async fn sign_up_with_the_cic_code_and_rotation() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    // No code yet: nothing signs anyone up.
    let mut p = Portal::new(&server);
    let r = p
        .post("/signup", &signup_form("AAAA-BBBB-CCCC", "vega"))
        .await;
    assert_eq!(r.status, 403);
    assert!(r.body.contains("That code is not valid."));

    let code = cic_code(&server, &mut admin).await;
    assert_eq!(code.len(), 14);
    let page = admin.get("/accounts").await;
    assert!(
        page.body.contains(&code),
        "plain text, so it can be shown again"
    );

    let mut vega = sign_up(&server, &code.to_lowercase(), "vega").await;
    let home = vega.get("/").await;
    assert_eq!(home.status, 200);
    assert!(!home.body.contains(r#"href="/accounts""#), "no admin pages");
    assert_eq!(vega.get("/accounts").await.status, 403);
    assert_eq!(vega.get("/server").await.status, 403);
    // Usernames are told apart behind the code (accepted), and handles are unique too.
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "vega"))
        .await;
    assert!(r.body.contains("That username is taken."));
    let mut f = signup_form(&code, "rho").to_vec();
    f[2] = ("handle", "VEGA");
    let r = Portal::new(&server).post("/signup", &f).await;
    assert!(r.body.contains("That handle is taken."));

    // Rotate: the old code stops, known users stay; the history says what each admitted.
    admin.post("/accounts", &[("op", "code_rotate")]).await;
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "late"))
        .await;
    assert_eq!(r.status, 403);
    assert_eq!(vega.get("/").await.status, 200);
    let new = cic_code(&server, &mut admin).await;
    sign_up(&server, &new, "rho").await;
    let page = admin.get("/accounts").await;
    assert!(page.body.contains("rotated</span> on"), "{}", page.body);
    assert!(page.body.contains("admitted 1"));
    assert!(page.body.contains("CIC code #1") && page.body.contains("CIC code #2"));
    admin.post("/accounts", &[("op", "code_revoke")]).await;
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&new, "later"))
        .await;
    assert_eq!(r.status, 403);
    assert!(
        server.relay.auth().file.by_name("vega").unwrap().via
            == cic_relay::users::Via::CicCode { generation: 1 }
    );
}

#[tokio::test]
async fn sign_up_is_limited_per_address_and_capped() {
    let server = start_with("max_accounts = 7\nsignups_per_hour = 5\n").await;
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    // Ten wrong codes from one address, then even the right one waits.
    for n in 0..cic_relay::auth::SIGNUP_FAILURES {
        let r = Portal::new(&server)
            .post(
                "/signup",
                &signup_form("AAAA-BBBB-CCCC", &format!("guess{n}")),
            )
            .await;
        assert_eq!(r.status, 403);
    }
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "vega"))
        .await;
    assert_eq!(r.status, 429);
    assert!(r.body.contains("Too many wrong codes"));
    server
        .relay
        .clock
        .advance(cic_relay::auth::SIGNUP_FAILURE_WINDOW_MS);
    // Five new accounts per address an hour, as set.
    for n in 0..5 {
        sign_up(&server, &code, &format!("pilot{n}")).await;
    }
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "sixth"))
        .await;
    assert_eq!(r.status, 429);
    assert!(r.body.contains("Too many new accounts"));
    server
        .relay
        .clock
        .advance(cic_relay::auth::SIGNUP_SUCCESS_WINDOW_MS);
    // The server-wide cap: 7 accounts, the admin and five pilots already.
    sign_up(&server, &code, "sixth").await;
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "eighth"))
        .await;
    assert_eq!(r.status, 409);
    assert!(r.body.contains("This CIC is full"));
    assert_eq!(server.relay.auth().file.users.len(), 7);
}

#[tokio::test]
async fn the_sign_up_rate_defaults_to_fifty_and_a_lower_one_is_enforced() {
    let server = start().await;
    assert_eq!(server.relay.config.signups_per_hour, 50);
    assert_eq!(cic_relay::auth::SIGNUP_SUCCESSES, 50);
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    // Past the old limit of five from one address.
    for n in 0..6 {
        sign_up(&server, &code, &format!("pilot{n}")).await;
    }

    let server = start_with("signups_per_hour = 2\n").await;
    assert_eq!(server.relay.config.signups_per_hour, 2);
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    for n in 0..2 {
        sign_up(&server, &code, &format!("pilot{n}")).await;
    }
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "third"))
        .await;
    assert_eq!(r.status, 429);
    assert!(r.body.contains("Too many new accounts"));
    assert_eq!(server.relay.auth().file.users.len(), 3);
}

#[tokio::test]
async fn a_reset_code_leads_straight_to_choosing_a_password() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    let mut vega = sign_up(&server, &code, "vega").await;
    let id = uid(&server, "vega");
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&id).unwrap().hardpoint.binding = Some(cic_relay::users::Binding {
                key: fleet_proto::Identity::from_seed([7; 32]).public(),
                bound_ms: 0,
                expires_ms: i64::MAX,
            });
            Ok(())
        })
        .unwrap();

    let page = admin
        .post_follow("/accounts", &[("op", "reset"), ("id", &id)])
        .await;
    let reset = shown_code(&page);
    assert_eq!(reset.len(), 14);
    let stored = std::fs::read_to_string(server.dir.path().join("data/users.json")).unwrap();
    assert!(!stored.contains(&reset), "only a digest is kept");
    // The reset ended their sessions and unbound their Hardpoint.
    assert_eq!(vega.get("/").await.location(), Some("/login"));
    assert!(
        server
            .relay
            .auth()
            .file
            .by_id(&id)
            .unwrap()
            .hardpoint
            .binding
            .is_none()
    );

    // The old password stops working at once.
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 401);
    assert!(server.relay.auth().file.by_id(&id).unwrap().hash.is_empty());

    // A wrong code is a failed sign-in.
    let mut p = Portal::new(&server);
    let r = p
        .post(
            "/login",
            &[("username", "vega"), ("password", "AAAA-BBBB-CCCC")],
        )
        .await;
    assert_eq!(r.status, 401);
    // The code: straight to choosing a password, and nothing else until then.
    let r = p
        .post("/login", &[("username", "vega"), ("password", &reset)])
        .await;
    assert_eq!(r.location(), Some("/choose-password"));
    assert_eq!(p.get("/").await.location(), Some("/choose-password"));
    assert_eq!(p.get("/account").await.location(), Some("/choose-password"));
    let page = p.get("/choose-password").await;
    assert!(page.body.contains("Choose a new password"));
    let new = "a brand new password";
    let r = p
        .post("/choose-password", &[("password", new), ("confirm", new)])
        .await;
    assert_eq!(r.location(), Some("/"));
    assert_eq!(p.get("/").await.status, 200);
    // Spent on use.
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", &reset)])
        .await;
    assert_eq!(r.status, 401);
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", new)])
        .await;
    assert_eq!(r.status, 303);

    // Ten minutes, then the code is dead.
    let page = admin
        .post_follow("/accounts", &[("op", "reset"), ("id", &id)])
        .await;
    let late = shown_code(&page);
    server.relay.clock.advance(cic_relay::users::RESET_MS);
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", &late)])
        .await;
    assert_eq!(r.status, 401);
    // Expired unused, the account stays locked: no password works until a new Reset.
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", new)])
        .await;
    assert_eq!(r.status, 401);
    let page = admin
        .post_follow("/accounts", &[("op", "reset"), ("id", &id)])
        .await;
    let again = shown_code(&page);
    let r = Portal::new(&server)
        .post("/login", &[("username", "vega"), ("password", &again)])
        .await;
    assert_eq!(r.location(), Some("/choose-password"));
}

#[tokio::test]
async fn accounts_add_revoke_delete_and_never_the_last_admin() {
    let server = start().await;
    let mut ops = first_admin(&server, "ops").await;
    let me = uid(&server, "ops");
    // Alone: the last admin stays, and cannot delete themselves.
    let page = ops.get("/account").await;
    assert!(page.body.contains("You are the last admin"));
    let page = ops
        .post_follow("/account", &[("op", "delete"), ("password", PASSWORD)])
        .await;
    assert!(page.body.contains("cannot be deleted"));

    // An admin-added user gets a one-time first code, valid 24 hours.
    let page = ops
        .post_follow(
            "/accounts",
            &[("op", "add"), ("username", "deputy"), ("admin", "on")],
        )
        .await;
    let first = shown_code(&page);
    assert!(page.body.contains("no password yet"));
    let dep_id = uid(&server, "deputy");
    let via = server.relay.auth().file.by_id(&dep_id).unwrap().via.clone();
    assert_eq!(via, cic_relay::users::Via::Admin { by: me.clone() });
    let mut dep = Portal::new(&server);
    let r = dep
        .post("/login", &[("username", "deputy"), ("password", &first)])
        .await;
    assert_eq!(r.location(), Some("/choose-password"));
    dep.post(
        "/choose-password",
        &[("password", PASSWORD), ("confirm", PASSWORD)],
    )
    .await;
    assert_eq!(dep.get("/accounts").await.status, 200);

    // Revoke: signed out and refused; enable lets them back.
    let page = ops
        .post_follow("/accounts", &[("op", "revoke"), ("id", &dep_id)])
        .await;
    assert!(page.body.contains("deputy revoked"));
    assert_eq!(dep.get("/").await.location(), Some("/login"));
    let r = dep
        .post("/login", &[("username", "deputy"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 403);
    assert!(r.body.contains("This account is disabled"));
    ops.post("/accounts", &[("op", "enable"), ("id", &dep_id)])
        .await;
    let r = dep
        .post("/login", &[("username", "deputy"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.status, 303);
    // Nobody acts on their own account from here.
    let page = ops
        .post_follow("/accounts", &[("op", "revoke"), ("id", &me)])
        .await;
    assert!(page.body.contains("Use your Account page"));

    // Deleting asks for the password, and takes them out of every event.
    let event = new_event(&mut ops, "Op", true).await;
    ops.post(
        &format!("/events/{event}"),
        &[("op", "admiral"), ("user", &dep_id)],
    )
    .await;
    assert_eq!(
        server
            .relay
            .events()
            .get(&event)
            .unwrap()
            .admiral
            .as_deref(),
        Some(dep_id.as_str())
    );
    let page = ops
        .post_follow(
            "/accounts",
            &[
                ("op", "delete"),
                ("id", &dep_id),
                ("password", "wrong wrong wrong"),
            ],
        )
        .await;
    assert!(page.body.contains("Wrong password"));
    let page = ops
        .post_follow(
            "/accounts",
            &[("op", "delete"), ("id", &dep_id), ("password", PASSWORD)],
        )
        .await;
    assert!(page.body.contains("deputy deleted"));
    assert_eq!(dep.get("/").await.location(), Some("/login"));
    let ev = server.relay.events().get(&event).unwrap().clone();
    assert_eq!(ev.admiral, None, "role unfilled");
    assert!(ev.members.is_empty());
    let page = ops.get(&format!("/events/{event}")).await;
    assert!(page.body.contains("role unfilled"));
}

#[tokio::test]
async fn self_service_handle_unbind_sign_out_everywhere_and_delete() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    let mut vega = sign_up(&server, &code, "vega").await;
    let mut other = Portal::new(&server);
    other
        .post("/login", &[("username", "vega"), ("password", PASSWORD)])
        .await;
    let id = uid(&server, "vega");

    let page = vega
        .post_follow("/account", &[("op", "handle"), ("handle", "Vega Lead")])
        .await;
    assert!(page.body.contains("Your handle is Vega Lead."));
    let page = vega
        .post_follow("/account", &[("op", "handle"), ("handle", "OPS")])
        .await;
    assert!(page.body.contains("That handle is taken."));

    // The Hardpoint panel: not connected, then bound, then unbound.
    let page = vega.get("/account").await;
    assert!(page.body.contains("Not connected"));
    assert!(page.body.contains("Make a connection code"));
    let key = fleet_proto::Identity::from_seed([3; 32]).public();
    let now = server.relay.now_ms();
    server
        .relay
        .update_users(|auth| {
            auth.file.by_id_mut(&id).unwrap().hardpoint.binding = Some(cic_relay::users::Binding {
                key,
                bound_ms: now,
                expires_ms: now + cic_relay::users::CONNECT_MS,
            });
            Ok(())
        })
        .unwrap();
    let page = vega.get("/account").await;
    assert!(page.body.contains(&format!(
        "Hardpoint connected, key <span class=\"mono\">{}</span>",
        key.fingerprint()
    )));
    let page = vega.post_follow("/account", &[("op", "unbind")]).await;
    assert!(page.body.contains("Hardpoint disconnected and unbound"));
    assert_eq!(
        server.relay.auth().file.by_id(&id).unwrap().hardpoint,
        Default::default()
    );

    // Sign out everywhere ends this session and the other.
    let r = vega.post("/account", &[("op", "everywhere")]).await;
    assert_eq!(r.location(), Some("/login"));
    assert_eq!(other.get("/").await.location(), Some("/login"));

    // Delete own account: password first, then gone from every event.
    vega.post("/login", &[("username", "vega"), ("password", PASSWORD)])
        .await;
    let event = new_event(&mut admin, "Op", true).await;
    vega.post(&format!("/events/{event}"), &[("op", "signup")])
        .await;
    assert_eq!(server.relay.events().get(&event).unwrap().members.len(), 1);
    let page = vega
        .post_follow(
            "/account",
            &[("op", "delete"), ("password", "nope nope nope")],
        )
        .await;
    assert!(page.body.contains("Wrong password"));
    let r = vega
        .post("/account", &[("op", "delete"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.location(), Some("/login"));
    assert!(server.relay.auth().file.by_name("vega").is_none());
    assert!(
        server
            .relay
            .events()
            .get(&event)
            .unwrap()
            .members
            .is_empty()
    );
}

#[tokio::test]
async fn a_plain_user_gets_the_same_strict_cookie() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&code, "vega"))
        .await;
    let cookie = r.cookies()[0].to_owned();
    for part in [
        "cic_session=",
        "Path=/",
        "HttpOnly",
        "SameSite=Strict",
        "Max-Age=43200",
    ] {
        assert!(cookie.contains(part), "{cookie}");
    }
    // Writes still need the portal's Origin.
    let mut vega = Portal::new(&server);
    vega.cookie = r.session();
    vega.extra = vec!["Origin: http://evil.example".to_owned()];
    assert_eq!(
        vega.post("/account", &[("op", "everywhere")]).await.status,
        403
    );
}

#[tokio::test]
async fn listed_and_unlisted_events_and_their_codes() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let code = cic_code(&server, &mut admin).await;
    let mut vega = sign_up(&server, &code, "vega").await;
    let listed = new_event(&mut admin, "Published op", true).await;
    let unlisted = new_event(&mut admin, "Quiet op", false).await;
    let draft = admin
        .post(
            "/events",
            &[
                ("name", "Draft op"),
                ("start", "2026-11-22T20:00"),
                ("length", "3"),
                ("listed", "on"),
            ],
        )
        .await
        .location()
        .unwrap()
        .trim_start_matches("/events/")
        .to_owned();

    // Only the published, open event is listed, and nobody is signed up automatically.
    let home = vega.get("/").await;
    assert!(home.body.contains("Published op"));
    assert!(!home.body.contains("Quiet op") && !home.body.contains("Draft op"));
    assert!(
        server
            .relay
            .events()
            .events
            .iter()
            .all(|e| e.members.is_empty())
    );
    assert_eq!(vega.get(&format!("/events/{unlisted}")).await.status, 404);
    assert_eq!(vega.get(&format!("/events/{draft}")).await.status, 404);
    let r = vega
        .post(&format!("/events/{unlisted}"), &[("op", "signup")])
        .await;
    assert_eq!(r.status, 404);

    // Signing up needs no unit: Unassigned.
    let page = vega
        .post_follow(&format!("/events/{listed}"), &[("op", "signup")])
        .await;
    assert!(
        page.body.contains("Signed up as Unassigned"),
        "{}",
        page.body
    );
    assert!(page.body.contains("There are no units to choose yet"));

    // The unlisted event's code, by the signed-in user.
    admin
        .post(&format!("/events/{unlisted}"), &[("op", "code_rotate")])
        .await;
    let ecode = server
        .relay
        .events()
        .get(&unlisted)
        .unwrap()
        .code
        .current()
        .unwrap()
        .code
        .clone();
    let r = vega.post("/join", &[("code", &ecode)]).await;
    assert_eq!(r.location(), Some(format!("/events/{unlisted}").as_str()));
    let ev = server.relay.events().get(&unlisted).unwrap().clone();
    assert_eq!(
        ev.member(&uid(&server, "vega")).unwrap().via,
        cic_relay::events::JoinVia::Code { generation: 1 }
    );
    // A new user signs up to the CIC and the event in one step with the event code.
    let mut guest = Portal::new(&server);
    let r = guest.post("/signup", &signup_form(&ecode, "guest")).await;
    assert_eq!(r.location(), Some(format!("/events/{unlisted}").as_str()));
    let ev = server.relay.events().get(&unlisted).unwrap().clone();
    assert_eq!(ev.members.len(), 2);
    assert_eq!(ev.code.current().unwrap().admitted, 2);
    let via = server
        .relay
        .auth()
        .file
        .by_name("guest")
        .unwrap()
        .via
        .clone();
    assert_eq!(
        via,
        cic_relay::users::Via::EventCode {
            event: unlisted.clone(),
            generation: 1
        }
    );
    // Revoked: nobody new, members stay.
    admin
        .post(&format!("/events/{unlisted}"), &[("op", "code_revoke")])
        .await;
    let r = Portal::new(&server)
        .post("/signup", &signup_form(&ecode, "late"))
        .await;
    assert_eq!(r.status, 403);
    assert_eq!(
        server.relay.events().get(&unlisted).unwrap().members.len(),
        2
    );
    let page = admin.get(&format!("/events/{unlisted}")).await;
    assert!(page.body.contains("revoked</span> on"));
}

#[tokio::test]
async fn units_roles_and_the_power_split_through_the_portal() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let mut people = std::collections::BTreeMap::new();
    for name in [
        "adm", "fcom", "cap", "pil", "wcom", "scom", "pil1", "loose", "outsider",
    ] {
        people.insert(name, known_user(&server, name).await);
    }
    let event = new_event(&mut admin, "Big op", true).await;
    let path = format!("/events/{event}");
    for name in ["fcom", "cap", "pil", "wcom", "scom", "pil1", "loose"] {
        people
            .get_mut(name)
            .unwrap()
            .post(&path, &[("op", "signup")])
            .await;
    }
    let id = |name: &str| uid(&server, name);
    let ev = || server.relay.events().get(&event).unwrap().clone();

    // Only an admin sets the admiral; a known user who had not signed up is added.
    let r = people
        .get_mut("fcom")
        .unwrap()
        .post_follow(&path, &[("op", "admiral"), ("user", &id("fcom"))])
        .await;
    assert!(r.body.contains("Only an admin sets the admiral."));
    admin
        .post(&path, &[("op", "admiral"), ("user", &id("adm"))])
        .await;
    assert_eq!(ev().admiral, Some(id("adm")));
    let adm = people.get_mut("adm").unwrap();
    let page = adm.get(&path).await;
    assert!(page.body.contains("You are the admiral"));
    assert!(
        !page.body.contains(r#"name="op" value="edit""#),
        "details are admin-only"
    );
    // A guest admiral finds people by exact username, not from the whole roster.
    assert!(!page.body.contains("outsider"));
    adm.post(&path, &[("op", "add_user"), ("username", "outsider")])
        .await;
    assert!(ev().member(&id("outsider")).is_some());
    let r = adm
        .post_follow(&path, &[("op", "add_user"), ("username", "nobody-here")])
        .await;
    assert!(r.body.contains("No such user."));

    // The admiral builds the top tier and sets its commanders.
    for (kind, name) in [("fleet", "First Fleet"), ("wing", "Air Wing")] {
        adm.post(&path, &[("op", "unit_add"), ("kind", kind), ("name", name)])
            .await;
    }
    let unit = |name: &str| {
        ev().units
            .iter()
            .find(|u| u.name == name)
            .map(|u| u.id.clone())
            .unwrap()
    };
    let (fleet, wing) = (unit("First Fleet"), unit("Air Wing"));
    adm.post(
        &path,
        &[("op", "lead"), ("unit", &fleet), ("user", &id("fcom"))],
    )
    .await;
    adm.post(
        &path,
        &[("op", "lead"), ("unit", &wing), ("user", &id("wcom"))],
    )
    .await;
    assert_eq!(ev().top_role(&id("fcom")), Some(Role::FleetCommander));

    // The fleet commander makes a ship, its captain and pilot; nothing outside the fleet.
    let fcom = people.get_mut("fcom").unwrap();
    fcom.post(
        &path,
        &[
            ("op", "unit_add"),
            ("kind", "ship"),
            ("name", "Polaris"),
            ("parent", &fleet),
        ],
    )
    .await;
    let ship = unit("Polaris");
    fcom.post(
        &path,
        &[("op", "lead"), ("unit", &ship), ("user", &id("cap"))],
    )
    .await;
    fcom.post(
        &path,
        &[
            ("op", "seat"),
            ("user", &id("pil")),
            ("place", &format!("{ship}:pilot")),
        ],
    )
    .await;
    let r = fcom
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &fleet), ("user", &id("pil"))],
        )
        .await;
    assert!(r.body.contains("outside the units you command"));
    let r = fcom
        .post_follow(
            &path,
            &[
                ("op", "unit_add"),
                ("kind", "squadron"),
                ("name", "X"),
                ("parent", &wing),
            ],
        )
        .await;
    assert!(r.body.contains("outside the units you command"));
    let r = fcom
        .post_follow(&path, &[("op", "kick"), ("user", &id("pil"))])
        .await;
    assert!(
        r.body
            .contains("Only an admin or the admiral removes people.")
    );
    // The commander sees their fleet and the Unassigned bucket, not the wing.
    let page = fcom.get(&path).await;
    assert!(page.body.contains("Polaris") && !page.body.contains("Air Wing"));
    assert!(page.body.contains("Unassigned"));
    assert!(
        page.body.contains(">loose<"),
        "names and handles, to recruit"
    );
    assert!(
        !page.body.contains("Event code"),
        "codes are for the admiral and admins"
    );

    // The wing commander's squadron: a pilot added gets a ship named after them.
    let wcom = people.get_mut("wcom").unwrap();
    wcom.post(
        &path,
        &[
            ("op", "unit_add"),
            ("kind", "squadron"),
            ("name", "Red"),
            ("parent", &wing),
        ],
    )
    .await;
    let red = unit("Red");
    wcom.post(
        &path,
        &[("op", "lead"), ("unit", &red), ("user", &id("scom"))],
    )
    .await;
    // The member chooses the squadron themselves: Pilot of their own ship.
    let pil1 = people.get_mut("pil1").unwrap();
    let page = pil1
        .post_follow(&path, &[("op", "choose"), ("unit", &red)])
        .await;
    assert!(page.body.contains("Your unit is set."));
    let e = ev();
    assert_eq!(e.top_role(&id("scom")), Some(Role::SquadronCommander));
    assert_eq!(e.top_role(&id("pil1")), Some(Role::Pilot));
    assert_eq!(e.children(Some(&red)).count(), 2);
    assert!(e.children(Some(&red)).any(|s| s.name == "pil1"));
    assert_eq!(e.top_role(&id("cap")), Some(Role::Captain));
    assert_eq!(e.member(&id("pil")).unwrap().seat, Some(Seat::Pilot));
    let page = pil1.get(&path).await;
    assert!(page.body.contains("Who you see on event day"));
    assert!(page.body.contains("pil1&#39;s ship") || page.body.contains("scom&#39;s ship"));
    assert!(
        !page.body.contains(r#"value="unit_add""#),
        "members change nothing"
    );

    // The admiral re-assigns and kicks; a kicked member cannot sign up again.
    let adm = people.get_mut("adm").unwrap();
    adm.post(
        &path,
        &[
            ("op", "seat"),
            ("user", &id("cap")),
            ("place", &format!("{ship}:crew")),
        ],
    )
    .await;
    adm.post(
        &path,
        &[
            ("op", "seat"),
            ("user", &id("scom")),
            ("place", &format!("{ship}:crew")),
        ],
    )
    .await;
    let e = ev();
    assert_eq!(e.unit(&red).unwrap().lead, None, "role unfilled");
    let page = adm.get(&path).await;
    assert!(page.body.contains("role unfilled"));
    let page = adm
        .post_follow(&path, &[("op", "kick"), ("user", &id("loose"))])
        .await;
    assert!(page.body.contains("Kicked"));
    let r = people
        .get_mut("loose")
        .unwrap()
        .post(&path, &[("op", "signup")])
        .await;
    assert_eq!(r.status, 404, "a kicked member no longer sees the event");
    let adm = people.get_mut("adm").unwrap();
    let r = adm
        .post_follow(&path, &[("op", "remove"), ("user", &id("adm"))])
        .await;
    assert!(r.body.contains("replaced by an admin"));
}

#[tokio::test]
async fn the_event_lifecycle_through_the_portal() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let made = admin
        .post(
            "/events",
            &[
                ("name", "Hauling run"),
                ("description", "Quantanium to Area18"),
                ("start", "2026-11-22T20:00"),
                ("length", "3"),
            ],
        )
        .await;
    let path = made.location().unwrap().to_owned();
    let id = path.trim_start_matches("/events/").to_owned();
    let state = |s: &common::Server| s.relay.events().get(&id).map(|e| e.state);
    assert_eq!(state(&server), Some(EventState::Draft));
    assert!(!server.relay.events().get(&id).unwrap().listed);
    let page = admin.get(&path).await;
    assert!(page.body.contains("Hauling run") && page.body.contains("Draft"));
    assert!(page.body.contains("Unlisted"));

    let bad = admin
        .post_follow(
            &path,
            &[
                ("op", "edit"),
                ("name", "Hauling run"),
                ("start", "2026-11-22T20:00"),
                ("length", "25"),
            ],
        )
        .await;
    assert!(bad.body.contains("The length must be 1 to 24 hours."));
    let span = server
        .relay
        .events()
        .get(&id)
        .map(|e| e.end_ms() - e.start_ms);
    assert_eq!(
        span,
        Some(3 * 3_600_000),
        "the refused edit changed nothing"
    );

    admin.post(&path, &[("op", "open")]).await;
    assert_eq!(state(&server), Some(EventState::Open));
    admin.post(&path, &[("op", "close")]).await;
    assert_eq!(state(&server), Some(EventState::Closed));
    admin.post(&path, &[("op", "open")]).await;
    assert_eq!(state(&server), Some(EventState::Open));

    let page = admin
        .post_follow(
            &path,
            &[("op", "delete"), ("password", "wrong wrong wrong")],
        )
        .await;
    assert!(page.body.contains("Wrong password; nothing was deleted."));
    let r = admin
        .post(&path, &[("op", "delete"), ("password", PASSWORD)])
        .await;
    assert_eq!(r.location(), Some("/"));
    assert_eq!(state(&server), None);
    assert!(admin.get("/").await.body.contains("Event deleted"));
}

#[tokio::test]
async fn an_event_has_a_start_and_a_length_in_hours() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let page = admin.get("/").await;
    assert!(
        page.body
            .contains(r#"<input name="start" type="datetime-local" required"#)
    );
    assert!(page.body.contains(
        r#"<label>Length (hours)<input name="length" type="number" required min="1" max="24" step="1" value="3""#
    ));
    assert!(!page.body.contains(r#"name="end""#));
    assert!(!page.body.contains("connect_hours"));
    let js = admin.get("/static/portal.js").await;
    assert!(!js.body.contains(r#"[name="end"]"#));

    for length in ["0", "25", "x", "2.5"] {
        let bad = admin
            .post_follow(
                "/events",
                &[
                    ("name", "Op"),
                    ("start", "2026-11-22T20:00"),
                    ("length", length),
                ],
            )
            .await;
        assert!(
            bad.body.contains("The length must be 1 to 24 hours."),
            "{length:?}"
        );
    }
    assert!(server.relay.events().events.is_empty());
    for (length, hours) in [("1", 1), ("24", 24)] {
        let made = admin
            .post(
                "/events",
                &[
                    ("name", "Op"),
                    ("start", "2026-11-22T20:00"),
                    ("length", length),
                ],
            )
            .await;
        let id = made.location().unwrap().trim_start_matches("/events/");
        assert_eq!(server.relay.events().get(id).unwrap().length_hours, hours);
    }
    // Without the field, 3 hours.
    let made = admin
        .post("/events", &[("name", "Op"), ("start", "2026-11-22T20:00")])
        .await;
    let path = made.location().unwrap().to_owned();
    let id = path.trim_start_matches("/events/").to_owned();
    assert_eq!(server.relay.events().get(&id).unwrap().length_hours, 3);

    // Shown as "ends about" in the viewer's zone, and edited.
    let page = admin.get(&path).await;
    assert!(
        page.body.contains(
            r#"ends about <time datetime="2026-11-22T23:00:00Z" data-from="2026-11-22T20:00:00Z">23:00</time>"#
        ),
        "{}",
        page.body
    );
    assert!(
        page.body.contains(
            r#"name="length" type="number" required min="1" max="24" step="1" value="3""#
        )
    );
    let page = admin
        .post_follow(
            &path,
            &[
                ("op", "edit"),
                ("name", "Op"),
                ("start", "2026-11-22T20:00"),
                ("length", "5"),
            ],
        )
        .await;
    assert!(page.body.contains("Details saved."));
    assert!(page.body.contains(r#"value="5""#));
    assert!(page.body.contains(">01:00 next day</time>"));
    admin
        .post(
            "/account",
            &[
                ("op", "time"),
                ("time_zone", "America/Denver"),
                ("clock", "12"),
            ],
        )
        .await;
    let list = admin.get("/").await;
    assert!(list.body.contains(">6:00 pm</time>"), "{}", list.body);
}

#[tokio::test]
async fn events_saved_with_an_end_load_with_a_length() {
    // 13:00 to 16:00 UTC, and one with no end.
    let start = 1_795_352_400_000_i64;
    let event = |id: &str, end: Option<i64>| {
        let mut e = serde_json::json!({
            "id": id, "name": id, "startMs": start, "state": "open", "listed": true,
            "connectHours": 6, "createdMs": 0,
        });
        if let Some(end) = end {
            e["endMs"] = end.into();
        }
        e
    };
    let file = serde_json::json!({
        "schemaVersion": 2,
        "events": [event("e-old", Some(start + 3 * 3_600_000)), event("e-none", None)],
    });
    let server = start_from("", |data| {
        std::fs::write(data.join("events.json"), file.to_string()).unwrap();
    })
    .await;
    let events = server.relay.events().clone();
    let old = events.get("e-old").unwrap();
    assert_eq!(
        (old.length_hours, old.old_end_ms),
        (3, Some(start + 3 * 3_600_000))
    );
    assert_eq!(old.end_ms(), start + 3 * 3_600_000);
    assert_eq!(events.get("e-none").unwrap().length_hours, 3);
    let saved = std::fs::read_to_string(server.dir.path().join("data/events.json")).unwrap();
    assert!(saved.contains(r#""lengthHours": 3"#), "{saved}");
    assert!(saved.contains(r#""endMs""#));
    assert!(!saved.contains("connectHours"));

    let mut admin = first_admin(&server, "ops").await;
    let page = admin.get("/events/e-old").await;
    assert!(page.body.contains(">16:00</time>"), "{}", page.body);
}

/// The `connect` token and `portal` of a `cic://` string shown in the copy box.
fn shown_invite(page: &common::Http) -> (String, Option<String>) {
    let at = page
        .body
        .find(r#"<textarea id="flash-copy""#)
        .expect("a long string wraps in a text box");
    let rest = &page.body[at..];
    let text = &rest[rest.find('>').unwrap() + 1..];
    let invite = text[..text.find("</textarea>").unwrap()].replace("&amp;", "&");
    assert!(invite.starts_with("cic://localhost:"), "{invite}");
    let query = invite.split_once('?').unwrap().1;
    let value = |name: &str| {
        query
            .split('&')
            .find_map(|p| p.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    assert!(value("key").is_some());
    assert!(value("event").is_none());
    (value("connect").unwrap(), value("portal"))
}

#[tokio::test]
async fn the_account_pages_connection_code_connects_hardpoint() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Op One", true).await;
    let mut vega = known_user(&server, "vega").await;
    let path = format!("/events/{event}");
    vega.post(&path, &[("op", "signup")]).await;
    let id = uid(&server, "vega");

    let page = vega.post_follow("/account", &[("op", "connect")]).await;
    assert!(page.body.contains("It is shown only now."), "{}", page.body);
    let (token, portal) = shown_invite(&page);
    let here = format!("http%3A%2F%2F127.0.0.1%3A{}", server.admin.port());
    assert_eq!(portal.as_deref(), Some(here.as_str()));
    assert!(fleet_proto::invite::is_connect_token(&token));
    assert!(!page.body.contains("Not connected"));
    // Shown once: the next page has no copy box.
    assert!(!vega.get("/account").await.body.contains("flash-copy"));

    let key = fleet_proto::Identity::generate().unwrap();
    let (conn, answer) = connect_as(&server, &key, Some(&token), None).await;
    assert!(
        matches!(answer, fleet_proto::Message::Joined { ref member, .. } if member.as_deref() == Some(id.as_str())),
        "{answer:?}"
    );
    let page = vega.get("/account").await;
    assert!(page.body.contains("Hardpoint connected"));
    assert!(page.body.contains(&key.public().fingerprint()));

    // The event page has no code of its own: it points to the Account page.
    let page = vega.get(&path).await;
    assert!(!page.body.contains("Connect Hardpoint to this event"));
    assert!(page.body.contains("make a connection code on your"));
    let page = vega.post_follow(&path, &[("op", "connect")]).await;
    assert!(!page.body.contains("flash-copy"));
    assert!(page.body.contains("Unknown action."), "{}", page.body);
    let page = admin.get(&path).await;
    assert!(!page.body.contains("Hardpoint connection"));
    assert!(!page.body.contains("Connection codes last"));
    assert!(page.body.contains("Event code"));
    // Reconnecting with the event named still works.
    drop(conn);
    let (_conn, answer) = connect_as(&server, &key, None, Some(&event)).await;
    assert!(
        matches!(answer, fleet_proto::Message::Joined { event: ref e, .. } if *e == event),
        "{answer:?}"
    );

    // "Disconnect and unbind" ends it.
    vega.post("/account", &[("op", "unbind")]).await;
    let binding = server
        .relay
        .auth()
        .file
        .by_id(&id)
        .unwrap()
        .hardpoint
        .binding
        .clone();
    assert!(binding.is_none());
}

#[tokio::test]
async fn ship_counts_unassigned_links_and_the_sign_up_hint() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Op One", true).await;
    let path = format!("/events/{event}");
    let unit = |name: &str| {
        server
            .relay
            .events()
            .get(&event)
            .unwrap()
            .units
            .iter()
            .find(|u| u.name == name)
            .map(|u| u.id.clone())
            .unwrap()
    };
    admin
        .post(
            &path,
            &[
                ("op", "unit_add"),
                ("kind", "fleet"),
                ("name", "First Fleet"),
            ],
        )
        .await;
    // A fleet alone offers nothing to choose.
    let mut early = known_user(&server, "early").await;
    let page = early.post_follow(&path, &[("op", "signup")]).await;
    assert!(
        page.body.contains("Choose a unit once there is one"),
        "{}",
        page.body
    );
    admin
        .post(
            &path,
            &[
                ("op", "unit_add"),
                ("kind", "ship"),
                ("name", "Andromeda"),
                ("parent", &unit("First Fleet")),
            ],
        )
        .await;
    let ship = unit("Andromeda");
    let mut people = std::collections::HashMap::new();
    for name in ["vega", "kestrel", "wren", "sable", "talon"] {
        let mut p = known_user(&server, name).await;
        let page = p.post_follow(&path, &[("op", "signup")]).await;
        assert!(
            page.body.contains("Choose a unit under Your sign-up below"),
            "{}",
            page.body
        );
        assert!(!page.body.contains("once there is one"));
        people.insert(name, p);
    }
    for (name, seat) in [("vega", "pilot"), ("kestrel", "copilot"), ("wren", "crew")] {
        admin
            .post(
                &path,
                &[
                    ("op", "seat"),
                    ("user", &uid(&server, name)),
                    ("place", &format!("{ship}:{seat}")),
                ],
            )
            .await;
    }

    let talon = uid(&server, "talon");
    let _conn = common::member(&server, &fleet_proto::Identity::generate().unwrap(), &talon).await;
    let page = admin.get(&path).await;
    assert!(
        page.body.contains(r#"Crew <span class="count">1</span>"#),
        "{}",
        page.body
    );
    let row = |handle: &str| {
        let at = page
            .body
            .find(&format!(r#"<span class="handle">{handle}</span>"#))
            .unwrap();
        let rest = &page.body[at..];
        rest[..rest.find("</li>").unwrap()].to_owned()
    };
    assert!(row("talon").contains("badge active\">connected"));
    assert!(row("sable").contains("not connected"));
    assert!(page.body.contains("reaches only that member"));
    assert!(!page.body.contains("nobody but the admiral"));
}

/// Every change Hardpoint's dialog could send (place, unassign, move, set and remove each lead)
/// made through the event page, with the power split: admins and the admiral anywhere, a
/// commander within their unit, a member nowhere.
#[tokio::test]
async fn every_role_and_unit_change_is_made_in_the_portal() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let names = [
        "adm", "fc", "wc", "gc", "qc", "dc", "a", "b", "c", "d", "e", "f", "m",
    ];
    let mut p = std::collections::BTreeMap::new();
    for name in names {
        p.insert(name, known_user(&server, name).await);
    }
    let event = new_event(&mut admin, "Op", true).await;
    let path = format!("/events/{event}");
    for name in names {
        p.get_mut(name)
            .unwrap()
            .post(&path, &[("op", "signup")])
            .await;
    }
    admin
        .post(&path, &[("op", "admiral"), ("user", &uid(&server, "adm"))])
        .await;
    let id = |name: &str| uid(&server, name);
    let ev = || server.relay.events().get(&event).unwrap().clone();
    let unit = |name: &str| {
        ev().units
            .iter()
            .find(|u| u.name == name)
            .map(|u| u.id.clone())
            .unwrap()
    };
    let refused = "That is outside the units you command.";

    // Units, by the admiral.
    let adm = p.get_mut("adm").unwrap();
    for (kind, name) in [("fleet", "Fleet"), ("wing", "Wing"), ("ground", "Ground")] {
        adm.post(&path, &[("op", "unit_add"), ("kind", kind), ("name", name)])
            .await;
    }
    let (fleet, wing, ground) = (unit("Fleet"), unit("Wing"), unit("Ground"));
    for (kind, name, parent) in [
        ("ship", "Polaris", &fleet),
        ("ship", "Idris", &fleet),
        ("squadron", "Red", &wing),
        ("squad", "Alpha", &ground),
    ] {
        adm.post(
            &path,
            &[
                ("op", "unit_add"),
                ("kind", kind),
                ("name", name),
                ("parent", parent),
            ],
        )
        .await;
    }
    let (polaris, idris, red, alpha) = (unit("Polaris"), unit("Idris"), unit("Red"), unit("Alpha"));
    let lead_of = |u: &str| ev().unit(u).unwrap().lead.clone();
    let seat_of = |name: &str| {
        let m = ev().member(&id(name)).unwrap().clone();
        (m.unit, m.seat)
    };

    // Fleet, wing and ground commanders: the admiral sets and removes them; a commander
    // cannot set their own unit's lead.
    for (u, who) in [(&fleet, "fc"), (&wing, "wc"), (&ground, "gc")] {
        let page = adm
            .post_follow(&path, &[("op", "lead"), ("unit", u), ("user", &id(who))])
            .await;
        assert!(page.body.contains("Commander set."), "{}", page.body);
        assert_eq!(lead_of(u), Some(id(who)));
    }
    let page = adm.get(&path).await;
    assert!(
        page.body
            .contains(r#"aria-label="Remove the Fleet Commander""#)
    );
    let page = adm
        .post_follow(&path, &[("op", "unlead"), ("unit", &ground)])
        .await;
    assert!(page.body.contains("Ground Commander: role unfilled."));
    assert_eq!(lead_of(&ground), None);
    let r = admin
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &ground), ("user", &id("gc"))],
        )
        .await;
    assert!(r.body.contains("Ground Commander set."));
    let r = p
        .get_mut("fc")
        .unwrap()
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &fleet), ("user", &id("a"))],
        )
        .await;
    assert!(r.body.contains(refused));
    let r = p
        .get_mut("m")
        .unwrap()
        .post_follow(&path, &[("op", "unlead"), ("unit", &wing)])
        .await;
    assert!(r.body.contains(refused));
    assert_eq!(lead_of(&wing), Some(id("wc")));

    let seat = |user: &str, unit: &str, seat: &str| {
        vec![
            ("op".to_owned(), "seat".to_owned()),
            ("user".to_owned(), id(user)),
            ("place".to_owned(), format!("{unit}:{seat}")),
        ]
    };
    async fn send(who: &mut Portal, path: &str, fields: &[(String, String)]) -> String {
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        who.post_follow(path, &pairs).await.body
    }

    // Ship seats, by the fleet commander: crew, pilot, copilot; not by the wing commander or
    // a member.
    let fc = p.get_mut("fc").unwrap();
    assert!(
        send(fc, &path, &seat("a", &polaris, "crew"))
            .await
            .contains("a seated as Crew.")
    );
    assert!(
        send(fc, &path, &seat("b", &polaris, "pilot"))
            .await
            .contains("b seated as Pilot.")
    );
    assert!(
        send(fc, &path, &seat("c", &polaris, "copilot"))
            .await
            .contains("c seated as Copilot.")
    );
    assert_eq!(seat_of("a"), (Some(polaris.clone()), Some(Seat::Crew)));
    assert_eq!(seat_of("b"), (Some(polaris.clone()), Some(Seat::Pilot)));
    assert_eq!(seat_of("c"), (Some(polaris.clone()), Some(Seat::Copilot)));
    let wc = p.get_mut("wc").unwrap();
    assert!(
        send(wc, &path, &seat("d", &polaris, "crew"))
            .await
            .contains(refused)
    );
    let m = p.get_mut("m").unwrap();
    assert!(
        send(m, &path, &seat("d", &polaris, "crew"))
            .await
            .contains(refused)
    );
    assert_eq!(seat_of("d"), (None, None));

    // A new pilot moves the old one to crew.
    let fc = p.get_mut("fc").unwrap();
    send(fc, &path, &seat("a", &polaris, "pilot")).await;
    assert_eq!(seat_of("a").1, Some(Seat::Pilot));
    assert_eq!(seat_of("b").1, Some(Seat::Crew));

    // Captain: set and removed by the fleet commander, not by the wing commander.
    let r = fc
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &polaris), ("user", &id("b"))],
        )
        .await;
    assert!(r.body.contains("Captain set."));
    assert_eq!(ev().top_role(&id("b")), Some(Role::Captain));
    let wc = p.get_mut("wc").unwrap();
    let r = wc
        .post_follow(&path, &[("op", "unlead"), ("unit", &polaris)])
        .await;
    assert!(r.body.contains(refused));
    let fc = p.get_mut("fc").unwrap();
    let r = fc
        .post_follow(&path, &[("op", "unlead"), ("unit", &polaris)])
        .await;
    assert!(r.body.contains("Captain: role unfilled."));
    assert_eq!(lead_of(&polaris), None);
    assert_eq!(seat_of("b").1, Some(Seat::Crew), "they keep their seat");

    // Pilot and copilot removed: back to Unassigned.
    for who in ["a", "c"] {
        let r = fc
            .post_follow(&path, &[("op", "unseat"), ("user", &id(who))])
            .await;
        assert!(r.body.contains("Moved to Unassigned."));
        assert_eq!(seat_of(who), (None, None));
    }
    let m = p.get_mut("m").unwrap();
    let r = m
        .post_follow(&path, &[("op", "unseat"), ("user", &id("b"))])
        .await;
    assert!(r.body.contains(refused));

    // Move between units: the fleet commander within the fleet; to the squad only the
    // admiral or an admin.
    let fc = p.get_mut("fc").unwrap();
    send(fc, &path, &seat("b", &idris, "crew")).await;
    assert_eq!(seat_of("b"), (Some(idris.clone()), Some(Seat::Crew)));
    assert!(
        send(fc, &path, &seat("b", &alpha, "soldier"))
            .await
            .contains(refused)
    );
    let gc = p.get_mut("gc").unwrap();
    assert!(
        send(gc, &path, &seat("b", &alpha, "soldier"))
            .await
            .contains(refused),
        "the ground commander does not command the ship they sit in"
    );
    let adm = p.get_mut("adm").unwrap();
    assert!(
        send(adm, &path, &seat("b", &alpha, "soldier"))
            .await
            .contains("b seated as Soldier.")
    );
    assert!(
        send(&mut admin, &path, &seat("b", &idris, "copilot"))
            .await
            .contains("b seated as Copilot.")
    );
    assert_eq!(seat_of("b"), (Some(idris.clone()), Some(Seat::Copilot)));

    // Squadron: the wing commander seats a pilot (a ship of their own) and sets the squadron
    // commander; the squadron commander adds a copilot to a ship in it.
    let wc = p.get_mut("wc").unwrap();
    assert!(
        send(wc, &path, &seat("d", &red, "pilot"))
            .await
            .contains("d seated as Pilot.")
    );
    let r = wc
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &red), ("user", &id("qc"))],
        )
        .await;
    assert!(r.body.contains("Squadron Commander set."));
    assert_eq!(ev().top_role(&id("qc")), Some(Role::SquadronCommander));
    let d_ship = unit("d");
    let page = admin.get(&path).await;
    assert!(
        page.body
            .contains(&format!(r#""{d_ship}:copilot">Copilot to d</option>"#)),
        "a squadron's ship by its pilot"
    );
    let qc = p.get_mut("qc").unwrap();
    assert!(
        send(qc, &path, &seat("e", &d_ship, "copilot"))
            .await
            .contains("e seated as Copilot.")
    );
    assert!(
        send(qc, &path, &seat("e", &d_ship, "crew"))
            .await
            .contains("pilot and an optional copilot only")
    );
    let fc = p.get_mut("fc").unwrap();
    assert!(
        send(fc, &path, &seat("f", &red, "pilot"))
            .await
            .contains(refused)
    );
    let wc = p.get_mut("wc").unwrap();
    let r = wc
        .post_follow(&path, &[("op", "unlead"), ("unit", &red)])
        .await;
    assert!(r.body.contains("Squadron Commander: role unfilled."));
    // The pilot leaves: their ship goes, the copilot with it.
    let r = wc
        .post_follow(&path, &[("op", "unseat"), ("user", &id("d"))])
        .await;
    assert!(r.body.contains("Moved to Unassigned."));
    assert!(ev().unit(&d_ship).is_none());
    assert_eq!(seat_of("e"), (None, None));

    // Squad: the ground commander seats a soldier and sets and removes the squad commander.
    let gc = p.get_mut("gc").unwrap();
    assert!(
        send(gc, &path, &seat("f", &alpha, "soldier"))
            .await
            .contains("f seated as Soldier.")
    );
    assert!(
        send(gc, &path, &seat("f", &alpha, "crew"))
            .await
            .contains("A squad takes soldiers.")
    );
    let r = gc
        .post_follow(
            &path,
            &[("op", "lead"), ("unit", &alpha), ("user", &id("dc"))],
        )
        .await;
    assert!(r.body.contains("Squad Commander set."));
    assert_eq!(seat_of("dc"), (Some(alpha.clone()), Some(Seat::Soldier)));
    // The squad commander commands their squad only.
    let dc = p.get_mut("dc").unwrap();
    let r = dc
        .post_follow(&path, &[("op", "unseat"), ("user", &id("f"))])
        .await;
    assert!(r.body.contains("Moved to Unassigned."));
    assert!(
        send(dc, &path, &seat("f", &polaris, "crew"))
            .await
            .contains(refused)
    );
    let gc = p.get_mut("gc").unwrap();
    let r = gc
        .post_follow(&path, &[("op", "unlead"), ("unit", &alpha)])
        .await;
    assert!(r.body.contains("Squad Commander: role unfilled."));
    assert_eq!(lead_of(&alpha), None);

    // Every member list on a unit card starts empty, and an empty choice moves nobody.
    let page = admin.get(&path).await;
    let choose =
        r#"<select name="user_2" aria-label="Member"><option value="">Choose member</option>"#;
    assert!(page.body.contains(choose), "seat forms");
    assert!(
        page.body
            .contains(r#"aria-label="Captain"><option value="">Choose member</option>"#)
    );
    assert!(
        !page
            .body
            .contains(r#"aria-label="Member"><option value="u-"#)
    );
    let before = ev();
    for fields in [
        vec![("op", "seat"), ("user", ""), ("place", "x")],
        vec![("op", "seat"), ("place", "x")],
        vec![("op", "lead"), ("unit", polaris.as_str()), ("user", "")],
        vec![("op", "lead"), ("unit", polaris.as_str())],
    ] {
        let mut fields = fields;
        let place = format!("{polaris}:crew");
        if let Some(p) = fields.iter_mut().find(|(k, _)| *k == "place") {
            p.1 = &place;
        }
        let r = admin.post_follow(&path, &fields).await;
        assert!(
            r.body.contains("Choose a member first; nobody was moved."),
            "{fields:?}"
        );
    }
    assert_eq!(ev(), before);
    // On a unit's own card the seat list names only the seat; elsewhere, the unit too.
    let card = |id: &str| {
        let at = page.body.find(&format!(r#"id="unit-{id}""#)).unwrap();
        let rest = &page.body[at..];
        rest[..rest.find("</section>").unwrap()].to_owned()
    };
    let ship = card(&idris);
    for label in ["Pilot", "Copilot", "Crew"] {
        let seat = label.to_ascii_lowercase();
        assert!(
            ship.contains(&format!(r#"{idris}:{seat}">{label}</option>"#)),
            "{label}"
        );
    }
    assert!(!ship.contains("Idris: Pilot"), "{ship}");
    assert!(
        !ship.contains(">Captain</option>"),
        "the captain is set by the Captain control only"
    );
    assert!(card(&alpha).contains(r#":soldier">Soldier</option>"#));
    let squadron = card(&red);
    assert!(squadron.contains(r#":pilot">Pilot (own ship)</option>"#));
    assert!(!squadron.contains("Red: "), "{squadron}");
    assert!(
        page.body.contains("Idris: Pilot"),
        "the Unassigned list names the unit"
    );

    // A member's page has none of these controls.
    let page = p.get_mut("m").unwrap().get(&path).await;
    for control in [
        r#"value="seat""#,
        r#"value="unseat""#,
        r#"value="lead""#,
        r#"value="unlead""#,
    ] {
        assert!(!page.body.contains(control), "{control}");
    }
}

#[tokio::test]
async fn the_connection_string_carries_the_portals_public_address() {
    // Through the trusted proxy: its forwarded scheme and host.
    let server =
        start_with("\n[admin]\nbehind_tls_proxy = true\ntrusted_proxy = \"127.0.0.1\"\n").await;
    let mut p = Portal::new(&server);
    p.extra = vec![
        "X-Forwarded-Proto: https".to_owned(),
        "X-Forwarded-Host: cic.example.org".to_owned(),
        "Origin: https://cic.example.org".to_owned(),
    ];
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    p.post(
        "/setup",
        &[
            ("code", &code),
            ("username", "ops"),
            ("password", PASSWORD),
            ("confirm", PASSWORD),
        ],
    )
    .await;
    let page = p.post_follow("/account", &[("op", "connect")]).await;
    let (_, portal) = shown_invite(&page);
    assert_eq!(portal.as_deref(), Some("https%3A%2F%2Fcic.example.org"));

    // The setting wins.
    let server = start_with("portal_url = \"https://cic.example.org/fleet/\"\n").await;
    let mut admin = first_admin(&server, "ops").await;
    let page = admin.post_follow("/account", &[("op", "connect")]).await;
    let (token, portal) = shown_invite(&page);
    assert_eq!(
        portal.as_deref(),
        Some("https%3A%2F%2Fcic.example.org%2Ffleet")
    );
    // Hardpoint's parser takes the string as before (the test relay's invite port is 0,
    // which it refuses, so a real one goes in).
    let at = page.body.find(r#"<textarea id="flash-copy""#).unwrap();
    let rest = &page.body[at..];
    let text = &rest[rest.find('>').unwrap() + 1..];
    let invite: fleet_proto::Invite = text[..text.find("</textarea>").unwrap()]
        .replace("&amp;", "&")
        .replace("localhost:0?", "localhost:7443?")
        .parse()
        .unwrap();
    assert_eq!(invite.connect.as_deref(), Some(token.as_str()));
}

#[tokio::test]
async fn the_accounts_page_searches_and_filters_without_scripts() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    for name in ["vega", "rho", "kite"] {
        known_user(&server, name).await;
    }
    admin
        .post(
            "/accounts",
            &[("op", "admin"), ("id", &uid(&server, "vega"))],
        )
        .await;
    admin
        .post(
            "/accounts",
            &[("op", "revoke"), ("id", &uid(&server, "kite"))],
        )
        .await;
    server
        .relay
        .update_users(|auth| {
            auth.file
                .users
                .iter_mut()
                .find(|u| u.username == "rho")
                .unwrap()
                .hardpoint
                .binding = Some(cic_relay::users::Binding {
                key: fleet_proto::Identity::from_seed([3; 32]).public(),
                bound_ms: 0,
                expires_ms: i64::MAX,
            });
            let by = auth.file.users[0].id.clone();
            for u in &mut auth.file.users {
                match u.username.as_str() {
                    "vega" => u.via = cic_relay::users::Via::Admin { by: by.clone() },
                    "kite" => u.via = cic_relay::users::Via::CicCode { generation: 1 },
                    _ => {}
                }
            }
            Ok(())
        })
        .unwrap();
    let rows = |body: &str| -> Vec<String> {
        ["ops", "vega", "rho", "kite"]
            .into_iter()
            .filter(|n| body.contains(&format!("<tr><td><b>{n}</b>")))
            .map(str::to_owned)
            .collect()
    };
    let page = admin.get("/accounts").await;
    assert!(
        page.body
            .contains(r#"<form method="get" action="/accounts""#)
    );
    assert!(page.body.contains("4 of 4 accounts"));
    assert!(!page.body.contains(">Clear</a>"));
    for (query, want) in [
        ("q=VE", vec!["vega"]),
        ("q=o", vec!["ops", "rho"]),
        ("admin=yes", vec!["ops", "vega"]),
        ("admin=no", vec!["rho", "kite"]),
        ("status=revoked", vec!["kite"]),
        ("status=active", vec!["ops", "vega", "rho"]),
        ("via=setup", vec!["ops", "rho"]),
        ("via=admin", vec!["vega"]),
        ("via=cic", vec!["kite"]),
        ("via=event", vec![]),
        ("via=migrated", vec![]),
        ("hardpoint=yes", vec!["rho"]),
        ("hardpoint=no", vec!["ops", "vega", "kite"]),
        (
            "q=&admin=no&status=active&via=setup&hardpoint=yes",
            vec!["rho"],
        ),
        ("q=i&admin=no&status=revoked", vec!["kite"]),
        ("admin=yes&status=revoked", vec![]),
    ] {
        let page = admin.get(&format!("/accounts?{query}")).await;
        assert_eq!(page.status, 200, "{query}");
        let mut got = rows(&page.body);
        got.sort();
        let mut want: Vec<String> = want.into_iter().map(str::to_owned).collect();
        want.sort();
        assert_eq!(got, want, "{query}");
        assert!(
            page.body.contains(&format!("{} of 4 accounts", want.len())),
            "{query}"
        );
        if want.is_empty() {
            assert!(page.body.contains("No accounts match."));
        }
        assert!(page.body.contains(">Clear</a>"), "{query}");
    }
    // The choices stay chosen, and the search is escaped.
    let page = admin
        .get("/accounts?q=%3Cb%3E&admin=no&status=revoked&via=event&hardpoint=yes")
        .await;
    for chosen in [
        r#"value="&lt;b&gt;""#,
        r#"<option value="no" selected>Not admin</option>"#,
        r#"<option value="revoked" selected>Revoked</option>"#,
        r#"<option value="event" selected>Event code</option>"#,
        r#"<option value="yes" selected>Connected</option>"#,
    ] {
        assert!(page.body.contains(chosen), "{chosen}");
    }
    assert!(page.body.contains("0 of 4 accounts"));
    let page = admin.get("/accounts?hardpoint=yes").await;
    assert!(page.body.contains("Hardpoint connected"));
}

#[tokio::test]
async fn a_unit_card_seats_several_members_at_once_or_none() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Op", true).await;
    let path = format!("/events/{event}");
    let names = ["fc", "a", "b", "c", "d", "out"];
    let mut p = std::collections::BTreeMap::new();
    for name in names {
        let mut portal = known_user(&server, name).await;
        portal.post(&path, &[("op", "signup")]).await;
        p.insert(name, portal);
    }
    let id = |name: &str| uid(&server, name);
    let ev = || server.relay.events().get(&event).unwrap().clone();
    for (kind, name) in [("fleet", "Fleet"), ("ground", "Ground")] {
        admin
            .post(&path, &[("op", "unit_add"), ("kind", kind), ("name", name)])
            .await;
    }
    let unit = |name: &str| {
        ev().units
            .iter()
            .find(|u| u.name == name)
            .map(|u| u.id.clone())
            .unwrap()
    };
    let (fleet, ground) = (unit("Fleet"), unit("Ground"));
    for (kind, name, parent) in [("ship", "Polaris", &fleet), ("squad", "Alpha", &ground)] {
        admin
            .post(
                &path,
                &[
                    ("op", "unit_add"),
                    ("kind", kind),
                    ("name", name),
                    ("parent", parent),
                ],
            )
            .await;
    }
    let (ship, squad) = (unit("Polaris"), unit("Alpha"));
    admin
        .post(
            &path,
            &[("op", "lead"), ("unit", &fleet), ("user", &id("fc"))],
        )
        .await;
    admin
        .post(
            &path,
            &[
                ("op", "seat"),
                ("user", &id("out")),
                ("place", &format!("{squad}:soldier")),
            ],
        )
        .await;

    // The card's form: three rows, each starting at "Choose member", and "Add another" for
    // the script.
    let page = admin.get(&path).await;
    for i in 0..3 {
        assert!(page.body.contains(&format!(
            r#"<select name="user_{i}" aria-label="Member"><option value="">Choose member</option>"#
        )));
    }
    assert!(page.body.contains(r#"value="seat_batch""#));
    assert!(
        page.body
            .contains(r#"data-add-row="20" hidden>Add another</button>"#)
    );

    let place = |name: &str| {
        let m = ev().member(&id(name)).unwrap().clone();
        (m.unit, m.seat)
    };
    let rows = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
        let mut out = vec![("op".to_owned(), "seat_batch".to_owned())];
        for (i, (who, seat)) in rows.iter().enumerate() {
            out.push((
                format!("user_{i}"),
                if who.is_empty() {
                    String::new()
                } else {
                    id(who)
                },
            ));
            out.push((format!("place_{i}"), (*seat).to_owned()));
        }
        out
    };
    async fn send(who: &mut Portal, path: &str, fields: &[(String, String)]) -> String {
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        who.post_follow(path, &pairs).await.body
    }
    let pilot = format!("{ship}:pilot");
    let copilot = format!("{ship}:copilot");
    let crew = format!("{ship}:crew");

    // Nothing chosen: nobody moves.
    let fc = p.get_mut("fc").unwrap();
    let body = send(fc, &path, &rows(&[("", &pilot), ("", &crew)])).await;
    assert!(body.contains("Choose a member first; nobody was moved."));

    // One bad row: the fleet commander may not move a soldier of the ground force.
    let before = ev();
    let body = send(fc, &path, &rows(&[("a", &pilot), ("out", &crew)])).await;
    assert!(
        body.contains("Row 2 (out): That is outside the units you command. Nobody was moved."),
        "{body}"
    );
    assert_eq!(ev(), before);
    // Duplicates and seat limits.
    let body = send(fc, &path, &rows(&[("a", &pilot), ("a", &crew)])).await;
    assert!(body.contains("Row 2 (a): they are in another row too. Nobody was moved."));
    let body = send(fc, &path, &rows(&[("a", &pilot), ("b", &pilot)])).await;
    assert!(body.contains("Row 2 (b): another row takes the same pilot seat. Nobody was moved."));
    let body = send(
        fc,
        &path,
        &rows(&[("a", &copilot), ("", &crew), ("b", &copilot)]),
    )
    .await;
    assert!(body.contains("Row 3 (b): another row takes the same copilot seat."));
    let body = send(fc, &path, &rows(&[("a", "nowhere")])).await;
    assert!(body.contains("Row 1 (a): choose a seat. Nobody was moved."));
    assert_eq!(ev(), before);

    // Success: empty rows skipped, the rest seated together.
    let body = send(
        fc,
        &path,
        &rows(&[
            ("a", &pilot),
            ("", &crew),
            ("b", &copilot),
            ("c", &crew),
            ("d", &crew),
        ]),
    )
    .await;
    assert!(
        body.contains("Seated 4: a as Pilot, b as Copilot, c as Crew, d as Crew."),
        "{body}"
    );
    assert_eq!(place("a"), (Some(ship.clone()), Some(Seat::Pilot)));
    assert_eq!(place("b"), (Some(ship.clone()), Some(Seat::Copilot)));
    assert_eq!(place("d"), (Some(ship.clone()), Some(Seat::Crew)));

    // A member cannot.
    let before = ev();
    let c = p.get_mut("c").unwrap();
    let body = send(c, &path, &rows(&[("c", &pilot)])).await;
    assert!(body.contains("That is outside the units you command."));
    assert_eq!(ev(), before);

    // A squad card seats several soldiers.
    let soldier = format!("{squad}:soldier");
    let body = send(
        &mut admin,
        &path,
        &rows(&[("c", &soldier), ("d", &soldier)]),
    )
    .await;
    assert!(body.contains("Seated 2: c as Soldier, d as Soldier."));
}

#[tokio::test]
async fn the_live_board_is_for_signed_in_members_only() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Nightfall", true).await;
    let path = format!("/events/{event}/live");
    let mut member = known_user(&server, "pilot").await;
    let mut outsider = known_user(&server, "stranger").await;
    let id = uid(&server, "pilot");
    server.add(&event, &[&id]);

    let r = Portal::new(&server).get(&path).await;
    assert_eq!(r.status, 303, "no session");
    assert_eq!(r.location(), Some("/login"));

    let r = member.get(&path).await;
    assert_eq!(r.status, 200, "{r:?}");
    assert!(r.body.contains(r#"<div id="live""#));
    assert!(r.body.contains(&format!(r#"data-me="{id}""#)));
    assert!(r.body.contains(r#"data-feed="live""#));
    assert!(
        r.body
            .contains(&format!(r#"data-layout="/events/{event}/layout""#))
    );
    let build = member.get("/version").await.body;
    assert!(r.body.contains(&format!(r#"data-build="{build}""#)));
    for script in [
        "/static/vendor/gridstack/gridstack-all.js",
        "/static/unit-grid.js",
        "/static/cic-live.js",
        "/static/cic-feed.js",
        "/static/dashboard.js",
    ] {
        assert!(
            r.body
                .contains(&format!(r#"<script src="{script}?v={build}" defer>"#)),
            "{script}"
        );
    }
    assert!(!r.body.contains("<script>"), "no inline script");
    assert!(
        !r.body.contains("cic-feed-mock"),
        "the fixture only on request"
    );
    let csp = r.header("content-security-policy").unwrap();
    assert!(csp.contains("script-src 'self'") && csp.contains("connect-src 'self'"));
    let event_page = member.get(&format!("/events/{event}")).await;
    assert!(
        event_page
            .body
            .contains(&format!(r#"href="/events/{event}/live""#))
    );

    // A listed event's page is open to anyone, its live board is not.
    assert_eq!(outsider.get(&path).await.status, 403);
    assert_eq!(
        admin.get(&path).await.status,
        403,
        "an admin with no place sees no cards"
    );
    assert_eq!(member.get("/events/nope/live").await.status, 404);
}

#[tokio::test]
async fn debug_builds_draw_the_live_board_from_the_fixture_on_request() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let event = new_event(&mut admin, "Nightfall", false).await;
    let mut member = known_user(&server, "pilot").await;
    server.add(&event, &[&uid(&server, "pilot")]);

    let page = member.get(&format!("/events/{event}/live?feed=mock")).await;
    let fixture = member.get("/dev/live-fixture.json").await;
    let mock = Portal::new(&server)
        .get("/static/dev/cic-feed-mock.js")
        .await;
    if cfg!(debug_assertions) {
        assert!(page.body.contains(r#"data-feed="mock""#));
        assert!(
            page.body
                .contains(r#"<script src="/static/dev/cic-feed-mock.js?v="#)
        );
        assert_eq!(fixture.status, 200);
        let fx: serde_json::Value = serde_json::from_str(&fixture.body).unwrap();
        assert_eq!(fx["roster"].as_array().unwrap().len(), 30);
        assert_eq!(mock.status, 200);
        let signed_out = Portal::new(&server).get("/dev/live-fixture.json").await;
        assert_eq!(signed_out.status, 303, "the fixture needs a session too");
    } else {
        assert!(page.body.contains(r#"data-feed="live""#));
        assert_eq!(fixture.status, 404);
        assert_eq!(mock.status, 404);
    }
}

#[tokio::test]
async fn the_live_board_assets_are_served_locally() {
    let server = start().await;
    for (path, kind) in [
        ("/static/cic-live.css", "text/css"),
        ("/static/cic-live.js", "text/javascript"),
        ("/static/unit-grid.js", "text/javascript"),
        ("/static/cic-feed.js", "text/javascript"),
        ("/static/dashboard.js", "text/javascript"),
        (
            "/static/vendor/gridstack/gridstack-all.js",
            "text/javascript",
        ),
        ("/static/vendor/gridstack/gridstack.min.css", "text/css"),
    ] {
        let r = http(server.admin, "GET", path, &[], "").await;
        assert_eq!(r.status, 200, "{path}");
        assert!(
            r.header("content-type").unwrap().starts_with(kind),
            "{path}"
        );
    }
}

/// A changed vendored file fails here until its sum in VERSION is updated on purpose.
#[test]
fn vendored_gridstack_matches_its_recorded_sums() {
    use sha2::{Digest, Sha256};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("static/vendor/gridstack");
    let version = std::fs::read_to_string(dir.join("VERSION")).unwrap();
    assert!(version.starts_with("gridstack 14.1.0 "));
    let sums: Vec<(&str, &str)> = version
        .lines()
        .skip_while(|l| *l != "sha256:")
        .skip(1)
        .filter_map(|l| l.split_once("  "))
        .collect();
    let names: Vec<&str> = sums.iter().map(|(_, f)| *f).collect();
    assert_eq!(
        names,
        [
            "gridstack-all.js",
            "gridstack-all.js.LICENSE.txt",
            "gridstack.min.css",
            "LICENSE"
        ]
    );
    for (sum, file) in sums {
        let bytes = std::fs::read(dir.join(file)).unwrap();
        let got: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(got, sum, "{file}");
    }
}

#[tokio::test]
async fn a_kick_prompts_to_rotate_the_codes_and_never_rotates_them_itself() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    cic_code(&server, &mut admin).await;
    let mut adm = known_user(&server, "adm").await;
    let mut stay = known_user(&server, "stay").await;
    for name in ["gone", "gone2"] {
        known_user(&server, name).await;
    }
    let id = |name: &str| uid(&server, name);
    let event = new_event(&mut admin, "Quiet op", false).await;
    let path = format!("/events/{event}");
    admin.post(&path, &[("op", "code_rotate")]).await;
    admin
        .post(&path, &[("op", "admiral"), ("user", &id("adm"))])
        .await;
    for name in ["stay", "gone", "gone2"] {
        admin
            .post(&path, &[("op", "add_user"), ("username", name)])
            .await;
    }
    let cic = || {
        server
            .relay
            .auth()
            .file
            .cic_code
            .current()
            .unwrap()
            .code
            .clone()
    };
    let event_code = || {
        let events = server.relay.events();
        events
            .get(&event)
            .unwrap()
            .code
            .current()
            .unwrap()
            .code
            .clone()
    };
    let (cic_before, event_before) = (cic(), event_code());
    const CIC_BUTTON: &str = r#"value="cic_code_rotate""#;
    const EVENT_BUTTON: &str = "Rotate this event's sign-up code";

    // The admin kicks: a prompt with both codes, and nothing rotated yet.
    let gone = id("gone");
    let r = admin.post(&path, &[("op", "kick"), ("user", &gone)]).await;
    let prompt = format!("{path}?kicked={gone}");
    assert_eq!(r.location(), Some(prompt.as_str()));
    let page = admin.get(&prompt).await;
    assert!(page.body.contains("Kicked"), "the flash still shows");
    assert!(page.body.contains("gone was kicked."));
    assert!(page.body.contains("Nothing rotates by itself."));
    assert!(page.body.contains("Rotate the CIC invite code") && page.body.contains(CIC_BUTTON));
    assert!(page.body.contains(EVENT_BUTTON));
    assert_eq!(
        (cic(), event_code()),
        (cic_before.clone(), event_before.clone())
    );

    // One click rotates the CIC code; the prompt stays for the event's code.
    server.relay.clock.advance(1000);
    let r = admin
        .post(&path, &[("op", "cic_code_rotate"), ("kicked", &gone)])
        .await;
    assert_eq!(r.location(), Some(prompt.as_str()));
    let page = admin.get(&prompt).await;
    assert_ne!(cic(), cic_before);
    assert_eq!(event_code(), event_before);
    assert!(
        page.body.contains("CIC sign-up code"),
        "the Accounts page's message"
    );
    assert!(
        page.body
            .contains("CIC invite code: rotated since the kick.")
    );
    assert!(!page.body.contains(CIC_BUTTON));
    assert!(page.body.contains(EVENT_BUTTON));
    let page = admin
        .post_follow(&path, &[("op", "code_rotate"), ("kicked", &gone)])
        .await;
    assert_ne!(event_code(), event_before);
    assert!(
        page.body
            .contains("Event sign-up code: rotated since the kick.")
    );
    assert!(!page.body.contains(EVENT_BUTTON));

    // The admiral sees the event's code only, and may not rotate the CIC code.
    let gone2 = id("gone2");
    let r = adm.post(&path, &[("op", "kick"), ("user", &gone2)]).await;
    let page = adm.get(r.location().unwrap()).await;
    assert!(page.body.contains("gone2 was kicked."));
    assert!(page.body.contains(EVENT_BUTTON));
    assert!(!page.body.contains(CIC_BUTTON) && !page.body.contains("CIC invite code"));
    let cic_now = cic();
    let page = adm
        .post_follow(&path, &[("op", "cic_code_rotate"), ("kicked", &gone2)])
        .await;
    assert!(
        page.body
            .contains("Only an admin rotates the CIC invite code.")
    );
    assert_eq!(cic(), cic_now);

    // No panel for someone not banned, nor for a member who does not run the event.
    let page = admin.get(&format!("{path}?kicked={}", id("stay"))).await;
    assert!(!page.body.contains("After the kick"));
    let page = stay.get(&prompt).await;
    assert_eq!(page.status, 200);
    assert!(!page.body.contains("After the kick"));
    // A `kicked` that is not a plain id never reaches the redirect.
    let r = admin
        .post(&path, &[("op", "code_rotate"), ("kicked", "x?y=z")])
        .await;
    assert_eq!(r.location(), Some(path.as_str()));

    // A listed event's code is not for keeping people out: only the CIC code is offered.
    let listed = new_event(&mut admin, "Open op", true).await;
    let path = format!("/events/{listed}");
    admin.post(&path, &[("op", "code_rotate")]).await;
    admin
        .post(&path, &[("op", "add_user"), ("username", "stay")])
        .await;
    let page = admin
        .post_follow(&path, &[("op", "kick"), ("user", &id("stay"))])
        .await;
    assert!(page.body.contains("stay was kicked."));
    assert!(page.body.contains(CIC_BUTTON));
    assert!(!page.body.contains(EVENT_BUTTON));
    // An admiral of a listed event has no code to rotate here, so no panel.
    admin
        .post(&path, &[("op", "admiral"), ("user", &id("adm"))])
        .await;
    admin
        .post(&path, &[("op", "add_user"), ("username", "gone")])
        .await;
    let r = adm
        .post(&path, &[("op", "kick"), ("user", &id("gone"))])
        .await;
    let page = adm.get(r.location().unwrap()).await;
    assert!(page.body.contains("Kicked"));
    assert!(!page.body.contains("After the kick"));
}

// Always-on events, templates and repeats.

#[tokio::test]
async fn an_always_on_event_is_joined_and_left_from_the_list_and_never_cleared() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let made = admin
        .post(
            "/events",
            &[("kind", "always_on"), ("name", "Hangout"), ("listed", "on")],
        )
        .await;
    let id = made
        .location()
        .unwrap()
        .trim_start_matches("/events/")
        .to_owned();
    let page = admin.get(&format!("/events/{id}")).await;
    assert!(page.body.contains("Always on"), "{}", page.body);
    assert!(!page.body.contains("Save as template"));
    assert!(!page.body.contains("Repeats</h2>"));
    let (state, org) = {
        let events = server.relay.events();
        let ev = events.get(&id).unwrap();
        (ev.state, ev.join_unit.clone().unwrap())
    };
    assert_eq!(state, EventState::Open);

    let mut pilot = known_user(&server, "pilot").await;
    let list = pilot.get("/").await;
    assert!(list.body.contains(">Join</button>"), "{}", list.body);
    let joined = pilot
        .post(
            &format!("/events/{id}"),
            &[("op", "signup"), ("from", "list")],
        )
        .await;
    assert_eq!(joined.location(), Some("/"));
    let me = uid(&server, "pilot");
    let place = server
        .relay
        .events()
        .get(&id)
        .unwrap()
        .member(&me)
        .and_then(|m| m.unit.clone());
    assert_eq!(place.as_deref(), Some(org.as_str()));
    let list = pilot.get("/").await;
    assert!(list.body.contains(">Leave</button>"), "{}", list.body);
    pilot
        .post(
            &format!("/events/{id}"),
            &[("op", "leave"), ("from", "list")],
        )
        .await;
    assert!(
        server
            .relay
            .events()
            .get(&id)
            .unwrap()
            .member(&me)
            .is_none()
    );

    // Admins close it, and delete it.
    admin
        .post(&format!("/events/{id}"), &[("op", "close")])
        .await;
    assert_eq!(
        server.relay.events().get(&id).unwrap().state,
        EventState::Closed
    );
    // Years later it is still there.
    server
        .relay
        .clock
        .set(server.relay.now_ms() + 3000 * cic_relay::clock::DAY_MS);
    assert!(server.relay.clear_ended().is_empty());
    assert!(server.relay.events().get(&id).is_some());

    let mut admin = Portal::new(&server);
    admin
        .post("/login", &[("username", "ops"), ("password", PASSWORD)])
        .await;
    admin
        .post(
            &format!("/events/{id}"),
            &[("op", "delete"), ("password", PASSWORD)],
        )
        .await;
    assert!(server.relay.events().get(&id).is_none());
}

/// A new event from `template`, starting at a fixed time; returns its id.
async fn from_template(admin: &mut Portal, template: &str) -> String {
    let r = admin
        .post(
            "/templates",
            &[
                ("op", "create"),
                ("template", template),
                ("start", "2026-12-04T20:00"),
            ],
        )
        .await;
    r.location()
        .unwrap()
        .trim_start_matches("/events/")
        .to_owned()
}

#[tokio::test]
async fn an_event_saved_as_a_template_makes_new_events() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let id = new_event(&mut admin, "Friday op", false).await;
    let adm = server.user("adm");
    let pil = server.user("pil");
    server.admiral(&id, &adm);
    server.add(&id, &[&pil]);
    let fleet = server.unit(&id, cic_relay::events::UnitKind::Fleet, "First", None);
    let ship = server.unit(
        &id,
        cic_relay::events::UnitKind::Ship,
        "Polaris",
        Some(&fleet),
    );
    server.seat(&id, &pil, &ship, Seat::Pilot);
    admin
        .post(&format!("/events/{id}"), &[("op", "code_rotate")])
        .await;
    admin
        .post(&format!("/events/{id}"), &[("op", "kick"), ("user", &pil)])
        .await;
    server.add(&id, &[&pil]);
    server.seat(&id, &pil, &ship, Seat::Pilot);

    let page = admin.get(&format!("/events/{id}")).await;
    assert!(page.body.contains("Save as template"), "{}", page.body);
    assert!(page.body.contains("Include assigned members and roles"));
    let saved = admin
        .post_follow(
            &format!("/events/{id}"),
            &[("op", "template_save"), ("template_name", "Bare")],
        )
        .await;
    assert!(saved.body.contains("Saved as a template"), "{}", saved.body);
    admin
        .post(
            &format!("/events/{id}"),
            &[
                ("op", "template_save"),
                ("template_name", "Crewed"),
                ("keep_members", "on"),
            ],
        )
        .await;
    assert!(
        server
            .dir
            .path()
            .join("data")
            .join(cic_relay::templates::TEMPLATES_FILE)
            .exists()
    );

    let page = admin.get("/templates").await;
    assert!(page.body.contains("Bare") && page.body.contains("Crewed"));
    let tid = |name: &str| {
        server
            .relay
            .templates()
            .templates
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .id
            .clone()
    };
    let bare = tid("Bare");
    admin
        .post(
            "/templates",
            &[("op", "rename"), ("template", &bare), ("name", "Empty op")],
        )
        .await;
    assert_eq!(tid("Empty op"), bare);

    let empty = from_template(&mut admin, &bare).await;
    let crewed = from_template(&mut admin, &tid("Crewed")).await;
    {
        let events = server.relay.events();
        let e = events.get(&empty).unwrap();
        assert_eq!(e.name, "Empty op");
        assert_eq!(e.state, EventState::Draft);
        assert!(!e.listed);
        assert_eq!(e.units.len(), 2);
        assert!(e.members.is_empty() && e.admiral.is_none());
        assert!(e.code.generations.is_empty() && e.bans.is_empty());
        let c = events.get(&crewed).unwrap();
        assert_eq!(c.admiral.as_deref(), Some(adm.as_str()));
        assert_eq!(c.member(&pil).unwrap().seat, Some(Seat::Pilot));
        assert!(c.code.generations.is_empty() && c.bans.is_empty());
        assert_eq!(c.start_ms, events.get(&empty).unwrap().start_ms);
    }

    // Templates are backed up, and only admins see them.
    admin.post("/server", &[("op", "backup")]).await;
    let backup = std::fs::read_dir(server.dir.path().join("backups"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let copy: serde_json::Value = serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
    assert_eq!(
        copy["files"]["templates.json"]["templates"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let mut member = known_user(&server, "member").await;
    assert_eq!(member.get("/templates").await.status, 403);

    admin
        .post("/templates", &[("op", "delete"), ("template", &bare)])
        .await;
    assert_eq!(server.relay.templates().templates.len(), 1);
}

#[tokio::test]
async fn a_repeating_event_makes_its_next_occurrence_when_it_ends() {
    let server = start().await;
    let mut admin = first_admin(&server, "ops").await;
    let id = new_event(&mut admin, "Weekly", true).await;
    let pil = server.user("pil");
    server.add(&id, &[&pil]);
    let page = admin
        .post_follow(
            &format!("/events/{id}"),
            &[
                ("op", "repeat"),
                ("every", "week"),
                ("days", "7"),
                ("ends", "after"),
                ("times", "2"),
            ],
        )
        .await;
    assert!(page.body.contains("Repeat saved"), "{}", page.body);
    assert!(page.body.contains("repeats every week, occurrence 1 of 2"));

    let (start, end) = {
        let events = server.relay.events();
        let e = events.get(&id).unwrap();
        (e.start_ms, e.end_ms())
    };
    // The event has a fixed date, so the clock is put around its end, whatever today is.
    server.relay.clock.set(end - 60_000);
    server.relay.tick();
    assert_eq!(server.relay.events().events.len(), 1);
    server.relay.clock.set(end);
    server.relay.tick();
    server.relay.tick();
    let next = {
        let events = server.relay.events();
        assert_eq!(events.events.len(), 2, "only one next occurrence");
        let next = events.events.iter().find(|e| e.id != id).unwrap();
        assert_eq!(next.start_ms, start + 7 * cic_relay::clock::DAY_MS);
        assert_eq!(next.state, EventState::Open);
        assert!(next.members.is_empty(), "members are not kept unless asked");
        next.id.clone()
    };
    // The second of two is the last.
    let next_end = server.relay.events().get(&next).unwrap().end_ms();
    server.relay.clock.set(next_end);
    server.relay.tick();
    assert_eq!(server.relay.events().events.len(), 2);

    // Stopping the repeat stops new ones.
    let other = new_event(&mut admin, "Daily", true).await;
    admin
        .post(
            &format!("/events/{other}"),
            &[
                ("op", "repeat"),
                ("every", "days"),
                ("days", "1"),
                ("ends", "never"),
            ],
        )
        .await;
    assert!(server.relay.events().get(&other).unwrap().repeat.is_some());
    admin
        .post(
            &format!("/events/{other}"),
            &[("op", "repeat"), ("every", "none")],
        )
        .await;
    assert!(server.relay.events().get(&other).unwrap().repeat.is_none());
    let bad = admin
        .post_follow(
            &format!("/events/{other}"),
            &[("op", "repeat"), ("every", "days"), ("days", "91")],
        )
        .await;
    assert!(bad.body.contains("every 1 to 90 days"), "{}", bad.body);
}
