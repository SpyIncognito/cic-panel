//! A relay on local ports for tests: the fleet port over real TLS, the admin portal over HTTP,
//! a fleet client, and a small HTTP client.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use cic_relay::binding::{Binding, bound_transcript};
use cic_relay::events::{Actor, EventDetails, EventState, Seat, UnitKind};
use cic_relay::relay::{Relay, now_ms};
use cic_relay::users::Via;
use fleet_proto::card::{CARD_SCHEMA, Card, FieldValue, Fields, Life, Sharing, Tone};
use fleet_proto::hello::capability;
use fleet_proto::identity::{CHALLENGE_WINDOW_MS, Side};
use fleet_proto::{
    Challenge, Hello, Identity, IdentityError, Message, Nonce, PublicKey, RefusalCode, Signature,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub const WAIT: Duration = Duration::from_secs(5);
/// How long to wait to be sure something does not arrive.
pub const QUIET: Duration = Duration::from_millis(300);

/// Any certificate will do: the pin is the server's identity key, checked in the handshake.
/// Signatures are still checked, so the TLS session is bound to the certificate's key.
#[derive(Debug)]
struct AnyCert(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub struct Server {
    pub addr: SocketAddr,
    pub admin: SocketAddr,
    pub relay: Arc<Relay>,
    pub key: PublicKey,
    pub dir: tempfile::TempDir,
}

pub const BASE_CONFIG: &str = r#"
server_name = "Test CIC"
hostname = "localhost"
fleet_listen = "127.0.0.1:0"
admin_listen = "127.0.0.1:1"
data_dir = "data"
backup_dir = "backups"
"#;

pub async fn start() -> Server {
    start_with("").await
}

/// A relay with `extra` appended to the config.
pub async fn start_with(extra: &str) -> Server {
    start_from(extra, |_| {}).await
}

/// A relay whose data folder `fill` writes into first, as one left by an earlier version.
pub async fn start_from(extra: &str, fill: impl FnOnce(&std::path::Path)) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    fill(&data);
    let text = format!("{BASE_CONFIG}{extra}");
    let config = cic_relay::config::Config::parse(&text, dir.path()).unwrap();
    let (store, identity) = cic_relay::prepare(&config).unwrap();
    let tls = TlsAcceptor::from(cic_relay::tls::server_config(&config).unwrap());
    let relay = Relay::new(config, identity, store).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(relay.clone().serve(listener, tls));
    let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin = admin_listener.local_addr().unwrap();
    tokio::spawn(cic_relay::admin::serve(admin_listener, relay.clone()));
    Server {
        addr,
        admin,
        key: relay.public_key(),
        relay,
        dir,
    }
}

pub const ADMIN: Actor = Actor {
    user: "test-admin",
    admin: true,
};

impl Server {
    /// A CIC account; returns its user id. The handle is the username.
    pub fn user(&self, username: &str) -> String {
        let now = self.relay.now_ms();
        self.relay
            .update_users(|auth| {
                let u = auth.file.new_user(
                    username.to_owned(),
                    None,
                    String::new(),
                    Via::Setup,
                    now,
                )?;
                let id = u.id.clone();
                auth.file.users.push(u);
                Ok(id)
            })
            .unwrap()
    }

    /// An open event; returns its id.
    pub fn open_event(&self, name: &str) -> String {
        let now = self.relay.now_ms();
        self.relay
            .update_events(|file| {
                let id = file.create(
                    &EventDetails {
                        name: name.to_owned(),
                        description: String::new(),
                        start_ms: now,
                        length_hours: cic_relay::events::DEFAULT_LENGTH_HOURS,
                        listed: true,
                    },
                    now,
                )?;
                file.get_mut(&id).unwrap().state = EventState::Open;
                Ok(id)
            })
            .unwrap()
    }

    /// Runs `f` on one event as a server admin.
    pub fn edit<R>(
        &self,
        event: &str,
        f: impl FnOnce(&mut cic_relay::events::Event) -> Result<R, String>,
    ) -> R {
        self.relay
            .update_events(|file| f(file.get_mut(event).ok_or("no such event")?))
            .unwrap()
    }

    /// Adds `users` to `event`, Unassigned.
    pub fn add(&self, event: &str, users: &[&str]) {
        let now = self.relay.now_ms();
        self.edit(event, |ev| {
            for u in users {
                ev.add_member(ADMIN, u, now)?;
            }
            Ok(())
        });
    }

    pub fn unit(&self, event: &str, kind: UnitKind, name: &str, parent: Option<&str>) -> String {
        self.edit(event, |ev| ev.add_unit(ADMIN, kind, name, parent))
    }

    pub fn seat(&self, event: &str, user: &str, unit: &str, seat: Seat) {
        let handle = self.handle(user);
        self.edit(event, |ev| ev.seat(ADMIN, user, unit, seat, &handle));
    }

    pub fn lead(&self, event: &str, unit: &str, user: &str) {
        let handle = self.handle(user);
        self.edit(event, |ev| ev.set_lead(ADMIN, unit, Some(user), &handle));
    }

    pub fn admiral(&self, event: &str, user: &str) {
        let now = self.relay.now_ms();
        self.edit(event, |ev| ev.set_admiral(ADMIN, Some(user), now));
    }

    pub fn handle(&self, user: &str) -> String {
        self.relay.auth().file.by_id(user).unwrap().handle.clone()
    }

    /// A connection token for `user`, as the Account page makes it.
    pub fn token(&self, user: &str) -> String {
        let now = self.relay.now_ms();
        let token = self
            .relay
            .update_users(|auth| {
                auth.file
                    .by_id_mut(user)
                    .unwrap()
                    .issue_connect_code(now)
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        self.relay.unbind(user);
        token
    }
}

/// A TLS client that takes any certificate, as the app does.
pub fn tls_connector() -> TlsConnector {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

pub async fn tls_connect(addr: SocketAddr) -> TlsStream<TcpStream> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    tls_connector().connect(name, tcp).await.unwrap()
}

pub struct Conn {
    reader: BufReader<ReadHalf<TlsStream<TcpStream>>>,
    writer: WriteHalf<TlsStream<TcpStream>>,
    /// This TLS session's exporter value, as the client sees it.
    pub binding: Binding,
}

impl Conn {
    pub async fn open(addr: SocketAddr) -> Self {
        let tls = tls_connect(addr).await;
        let binding = Binding::export(tls.get_ref().1).unwrap();
        let (r, w) = tokio::io::split(tls);
        Self {
            reader: BufReader::new(r),
            writer: w,
            binding,
        }
    }

    pub async fn send_line(&mut self, line: &[u8]) {
        self.writer.write_all(line).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    pub async fn send(&mut self, m: &Message) {
        self.send_line(&m.encode()).await;
    }

    /// The next message, or `None` once the relay closes.
    pub async fn recv(&mut self) -> Option<Message> {
        self.recv_within(WAIT)
            .await
            .expect("the relay answers in time")
    }

    /// The next message within `wait`: `Err` if none came, `Ok(None)` once closed.
    pub async fn recv_within(&mut self, wait: Duration) -> Result<Option<Message>, ()> {
        let mut line = Vec::new();
        match timeout(wait, self.reader.read_until(b'\n', &mut line)).await {
            Err(_) => Err(()),
            Ok(n) => Ok((n.unwrap_or(0) > 0).then(|| Message::decode(&line).unwrap())),
        }
    }

    /// The next member card (ship cards skipped), skipping other messages; `None` if none
    /// comes soon or the relay closes.
    pub async fn next_card(&mut self) -> Option<Card> {
        loop {
            match self.recv_within(QUIET).await {
                Ok(Some(Message::Card { card })) if card.ship_unit().is_none() => {
                    return Some(card);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(()) => return None,
            }
        }
    }

    /// Every message already waiting, read until the line is quiet for `wait`.
    pub async fn waiting(&mut self, wait: Duration) -> Vec<Message> {
        let mut seen = Vec::new();
        while let Ok(Some(m)) = self.recv_within(wait).await {
            seen.push(m);
        }
        seen
    }

    /// The next ship card, skipping other messages.
    pub async fn next_ship_card(&mut self) -> Option<Card> {
        loop {
            match self.recv_within(QUIET).await {
                Ok(Some(Message::Card { card })) if card.ship_unit().is_some() => {
                    return Some(card);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(()) => return None,
            }
        }
    }

    /// Everything that arrives until the line is quiet (or closes).
    pub async fn drain(&mut self) -> Vec<Message> {
        let mut seen = Vec::new();
        while let Ok(Some(line)) = self.recv_within(QUIET).await {
            seen.push(line);
        }
        seen
    }

    pub async fn hello(&mut self, identity: &Identity, nonce: Nonce, hello: Hello) {
        self.send(&Message::ClientHello {
            hello,
            key: identity.public(),
            nonce,
        })
        .await;
    }
}

pub fn hello() -> Hello {
    Hello::new(
        "test-client",
        &[
            capability::CARDS,
            capability::JOIN,
            capability::CONNECT,
            capability::TLS_BINDING,
        ],
    )
}

/// The client's step 3 with `tls-binding`, written from the spec rather than the relay's code:
/// check the pin, the time and the server's proof over the transcript then the binding, and sign
/// the client transcript then the binding.
#[allow(clippy::too_many_arguments)]
pub fn bound_answer(
    identity: &Identity,
    nonce: Nonce,
    pinned: PublicKey,
    server: &PublicKey,
    challenge: &Challenge,
    proof: &Signature,
    binding: &Binding,
    now: i64,
) -> Result<Signature, IdentityError> {
    if pinned != *server {
        return Err(IdentityError::WrongServerKey);
    }
    if (now - challenge.timestamp_ms).abs() > CHALLENGE_WINDOW_MS {
        return Err(IdentityError::Stale);
    }
    let signed = |side| {
        let mut t = fleet_proto::identity::transcript(
            side,
            challenge,
            &nonce,
            server,
            &identity.public(),
            None,
        );
        t.extend_from_slice(&binding.0);
        t
    };
    server.verify(&signed(Side::Server), proof)?;
    let ours = identity.sign(&signed(Side::Client));
    // The relay's own layout is the same.
    assert_eq!(
        signed(Side::Client),
        bound_transcript(
            Side::Client,
            challenge,
            &nonce,
            server,
            &identity.public(),
            binding
        )
    );
    Ok(ours)
}

/// The handshake; returns the connection after the welcome.
pub async fn handshake(server: &Server, identity: &Identity) -> Conn {
    let mut conn = Conn::open(server.addr).await;
    let nonce = Nonce::random().unwrap();
    conn.hello(identity, nonce, hello()).await;
    let Some(Message::ServerHello {
        key,
        challenge,
        proof,
        server: name,
        ..
    }) = conn.recv().await
    else {
        panic!("expected serverHello");
    };
    assert_eq!(name, "Test CIC");
    let binding = conn.binding;
    let answer = bound_answer(
        identity,
        nonce,
        server.key,
        &key,
        &challenge,
        &proof,
        &binding,
        now_ms(),
    )
    .unwrap();
    conn.send(&Message::ClientProof { proof: answer }).await;
    match conn.recv().await {
        Some(Message::Welcome {
            event,
            capabilities,
        }) => {
            assert_eq!(event, "", "the event comes with connect");
            assert_eq!(
                capabilities,
                [
                    capability::CARDS,
                    capability::CONNECT,
                    capability::TLS_BINDING
                ]
            );
        }
        other => panic!("expected welcome, got {other:?}"),
    }
    conn
}

/// The handshake and `connect`; returns the connection and the relay's answer (`joined`,
/// `events` or `refused`).
pub async fn connect_as(
    server: &Server,
    identity: &Identity,
    token: Option<&str>,
    event: Option<&str>,
) -> (Conn, Message) {
    let mut conn = handshake(server, identity).await;
    conn.send(&Message::Connect {
        token: token.map(str::to_owned),
        event: event.map(str::to_owned),
    })
    .await;
    let answer = conn.recv().await.expect("an answer to connect");
    (conn, answer)
}

/// A member connected with a fresh general token and attached, with the first pushes read.
pub async fn member(server: &Server, identity: &Identity, user: &str) -> Conn {
    let token = server.token(user);
    let (mut conn, answer) = connect_as(server, identity, Some(&token), None).await;
    assert!(
        matches!(answer, Message::Joined { ref member, .. } if member.as_deref() == Some(user)),
        "{answer:?}"
    );
    conn.drain().await;
    conn
}

pub fn card_of(identity: &Identity, hull: &str) -> Card {
    Card {
        schema: CARD_SCHEMA,
        member: identity.public().to_string(),
        handle: "Vega".to_owned(),
        sharing: Sharing {
            ship: true,
            character: true,
            detail: false,
        },
        state: Some(Life::Up),
        fields: Fields(vec![
            ("ship.hull", FieldValue::text(hull, Tone::Ok)),
            ("char.health", FieldValue::text("100%", Tone::Ok)),
        ]),
        source: None,
    }
}

pub async fn refused(conn: &mut Conn) -> String {
    refusal(conn).await.0
}

/// The reason and code of the refusal the relay closes with.
pub async fn refusal(conn: &mut Conn) -> (String, Option<RefusalCode>) {
    loop {
        match conn.recv().await {
            Some(Message::Refused { reason, code }) => return (reason, code),
            Some(_) => {}
            None => panic!("closed without a reason"),
        }
    }
}

// HTTP

#[derive(Debug)]
pub struct Http {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Http {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn cookies(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// `name=value` of the session cookie set, if any (not a clearing one).
    pub fn session(&self) -> Option<String> {
        self.cookies()
            .into_iter()
            .filter_map(|c| c.split(';').next())
            .find(|kv| kv.contains("cic_session=") && !kv.ends_with('='))
            .map(str::to_owned)
    }

    pub fn location(&self) -> Option<&str> {
        self.header("location")
    }
}

pub fn form(pairs: &[(&str, &str)]) -> String {
    fn enc(s: &str) -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(b).to_string()
                }
                b' ' => "+".to_owned(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// One request; `headers` are extra lines such as `Cookie: x=y`.
pub async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[String],
    body: &str,
) -> Http {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        request.push_str(h);
        request.push_str("\r\n");
    }
    if method == "POST" {
        request.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    request.push_str(body);
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    timeout(WAIT, tcp.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_owned()
    };
    Http {
        status,
        headers,
        body,
    }
}

fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.push_str(&rest[..n]);
        body = &rest[n + 2..];
    }
    out
}

/// A browser-like client of the portal: keeps the session cookie, and sends the portal's own
/// Origin on writes.
pub struct Portal {
    pub addr: SocketAddr,
    pub cookie: Option<String>,
    pub extra: Vec<String>,
}

impl Portal {
    pub fn new(server: &Server) -> Self {
        Self {
            addr: server.admin,
            cookie: None,
            extra: Vec::new(),
        }
    }

    fn headers(&self, write: bool) -> Vec<String> {
        let mut h = self.extra.clone();
        if let Some(c) = &self.cookie {
            h.push(format!("Cookie: {c}"));
        }
        if write && !h.iter().any(|x| x.starts_with("Origin:")) {
            h.push(format!("Origin: http://{}", self.addr));
        }
        h
    }

    pub async fn get(&mut self, path: &str) -> Http {
        let r = http(self.addr, "GET", path, &self.headers(false), "").await;
        self.keep(&r);
        r
    }

    pub async fn post(&mut self, path: &str, pairs: &[(&str, &str)]) -> Http {
        let r = http(self.addr, "POST", path, &self.headers(true), &form(pairs)).await;
        self.keep(&r);
        r
    }

    fn keep(&mut self, r: &Http) {
        if let Some(s) = r.session() {
            self.cookie = Some(s);
        }
    }

    /// Follows a POST's redirect, as a browser would.
    pub async fn post_follow(&mut self, path: &str, pairs: &[(&str, &str)]) -> Http {
        let r = self.post(path, pairs).await;
        assert_eq!(r.status, 303, "{r:?}");
        let to = r.location().unwrap().to_owned();
        self.get(&to).await
    }
}

pub const PASSWORD: &str = "correct horse battery";

/// Creates the first admin through the setup page and returns a signed-in portal client.
pub async fn first_admin(server: &Server, username: &str) -> Portal {
    let code = server
        .relay
        .auth()
        .issue_setup_code(server.relay.now_ms())
        .unwrap()
        .unwrap()
        .code;
    let mut p = Portal::new(server);
    let r = p
        .post(
            "/setup",
            &[
                ("code", &code),
                ("username", username),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(r.status, 303, "{r:?}");
    assert_eq!(r.location(), Some("/"));
    assert!(p.cookie.is_some());
    p
}
