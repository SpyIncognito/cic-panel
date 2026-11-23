//! The fleet port over real TLS on a local port: the handshake both ways, bound to the TLS
//! session, and its refusals, and the admin port's health and counts.

mod common;

use std::sync::Arc;

use cic_relay::relay::{BINDING_REQUIRED, now_ms};
use common::*;
use fleet_proto::hello::{PROTOCOL_MAJOR, capability};
use fleet_proto::identity::{Side, transcript};
use fleet_proto::{Hello, Identity, IdentityError, Message, Nonce};
use rustls::ServerConfig;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

#[tokio::test]
async fn the_handshake_completes_and_waits_for_connect() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = handshake(&server, &id).await;
    // Cards before connect are refused.
    conn.send(&Message::Card {
        card: card_of(&id, "1%"),
    })
    .await;
    assert_eq!(refused(&mut conn).await, "expected connect");
    let metrics = server.relay.metrics.render();
    assert!(metrics.contains("cic_handshakes_ok_total 1"), "{metrics}");
}

#[tokio::test]
async fn a_different_protocol_major_is_refused() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    let mut h = hello();
    h.protocol.major = PROTOCOL_MAJOR + 1;
    conn.hello(&id, Nonce::random().unwrap(), h).await;
    let reason = refused(&mut conn).await;
    assert!(
        reason.contains(&format!("needs protocol {PROTOCOL_MAJOR}.x")),
        "{reason}"
    );
    assert_eq!(conn.recv().await, None);
    assert!(
        server
            .relay
            .metrics
            .render()
            .contains("cic_handshakes_refused_total 1")
    );
}

#[tokio::test]
async fn a_proof_from_another_key_is_refused() {
    let server = start().await;
    let claimed = Identity::generate().unwrap();
    let actual = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    let nonce = Nonce::random().unwrap();
    conn.hello(&claimed, nonce, hello()).await;
    let Some(Message::ServerHello {
        key,
        challenge,
        proof,
        ..
    }) = conn.recv().await
    else {
        panic!("expected serverHello");
    };
    // The client checks the server; the proof it sends is signed with a key it did not claim.
    let b = conn.binding;
    bound_answer(
        &claimed,
        nonce,
        server.key,
        &key,
        &challenge,
        &proof,
        &b,
        now_ms(),
    )
    .unwrap();
    // `actual` cannot even verify the server's proof, which binds `claimed`'s key.
    assert_eq!(
        bound_answer(
            &actual,
            nonce,
            server.key,
            &key,
            &challenge,
            &proof,
            &b,
            now_ms()
        ),
        Err(IdentityError::BadSignature)
    );
    conn.send(&Message::ClientProof {
        proof: actual.sign(b"anything"),
    })
    .await;
    assert!(refused(&mut conn).await.contains("signature"));
}

#[tokio::test]
async fn a_captured_proof_replayed_on_a_new_connection_is_refused() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let nonce = Nonce::random().unwrap();

    let mut first = Conn::open(server.addr).await;
    first.hello(&id, nonce, hello()).await;
    let Some(Message::ServerHello {
        key,
        challenge,
        proof,
        ..
    }) = first.recv().await
    else {
        panic!("expected serverHello");
    };
    let captured = bound_answer(
        &id,
        nonce,
        server.key,
        &key,
        &challenge,
        &proof,
        &first.binding,
        now_ms(),
    )
    .unwrap();
    first.send(&Message::ClientProof { proof: captured }).await;
    assert!(matches!(first.recv().await, Some(Message::Welcome { .. })));

    // Same key and nonce, the old answer: the new challenge has a new nonce, so it fails.
    let mut replay = Conn::open(server.addr).await;
    replay.hello(&id, nonce, hello()).await;
    assert!(matches!(
        replay.recv().await,
        Some(Message::ServerHello { .. })
    ));
    replay.send(&Message::ClientProof { proof: captured }).await;
    assert!(refused(&mut replay).await.contains("signature"));
}

#[tokio::test]
async fn a_client_refuses_a_server_with_another_identity() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    let nonce = Nonce::random().unwrap();
    conn.hello(&id, nonce, hello()).await;
    let Some(Message::ServerHello {
        key,
        challenge,
        proof,
        ..
    }) = conn.recv().await
    else {
        panic!("expected serverHello");
    };
    let pinned = Identity::generate().unwrap().public();
    assert_eq!(
        bound_answer(
            &id,
            nonce,
            pinned,
            &key,
            &challenge,
            &proof,
            &conn.binding,
            now_ms()
        ),
        Err(IdentityError::WrongServerKey)
    );
}

#[tokio::test]
async fn messages_before_the_handshake_are_refused() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    conn.send(&Message::Card {
        card: card_of(&id, "1%"),
    })
    .await;
    assert_eq!(refused(&mut conn).await, "expected clientHello");
}

#[tokio::test]
async fn the_admin_port_serves_health_and_counts() {
    let server = start().await;
    let health = http(server.admin, "GET", "/healthz", &[], "").await;
    assert_eq!(health.status, 200);
    assert_eq!(health.body, "ok\n");
    let metrics = http(server.admin, "GET", "/metrics", &[], "").await;
    assert!(
        metrics.body.contains("cic_connections_open 0"),
        "{metrics:?}"
    );
    assert!(metrics.body.contains("cic_joins_ok_total 0"), "{metrics:?}");
    assert_eq!(
        http(server.admin, "GET", "/nope", &[], "").await.status,
        404
    );
}

#[tokio::test]
async fn the_relay_offers_connect_and_tls_binding_not_join() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    conn.hello(&id, Nonce::random().unwrap(), hello()).await;
    let Some(Message::ServerHello { hello: theirs, .. }) = conn.recv().await else {
        panic!("expected serverHello");
    };
    for c in [
        capability::CARDS,
        capability::SUBSCRIBE,
        capability::STRUCTURE,
        capability::CONNECT,
        capability::TLS_BINDING,
    ] {
        assert!(theirs.has(c), "{c} in {theirs:?}");
    }
    assert!(!theirs.has(capability::JOIN), "join is peer to peer");
    assert_eq!(theirs.protocol.major, 2);
}

#[tokio::test]
async fn a_client_without_tls_binding_is_refused() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    let old = Hello::new("old-client", &[capability::CARDS, capability::CONNECT]);
    conn.hello(&id, Nonce::random().unwrap(), old).await;
    // Refused before any challenge is issued.
    assert_eq!(
        conn.recv().await,
        Some(Message::Refused {
            reason: BINDING_REQUIRED.to_owned(),
            code: None,
        })
    );
    assert_eq!(BINDING_REQUIRED, "tls-binding required");
    assert_eq!(conn.recv().await, None);
}

#[tokio::test]
async fn a_client_that_signs_without_the_binding_is_refused() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(server.addr).await;
    let nonce = Nonce::random().unwrap();
    conn.hello(&id, nonce, hello()).await;
    let Some(Message::ServerHello { key, challenge, .. }) = conn.recv().await else {
        panic!("expected serverHello");
    };
    // The fleet-proto 0.1 proof: the transcript alone.
    let unbound = id.sign(&transcript(
        Side::Client,
        &challenge,
        &nonce,
        &key,
        &id.public(),
        None,
    ));
    conn.send(&Message::ClientProof { proof: unbound }).await;
    assert!(refused(&mut conn).await.contains("signature"));
}

/// A self-signed TLS server, as a man in the middle would run: any certificate passes the app's
/// TLS layer, since the app pins the identity key instead.
fn mitm_acceptor() -> TlsAcceptor {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// Ends the client's TLS, opens its own to the relay, and passes the plaintext both ways.
async fn mitm(relay: std::net::SocketAddr) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = mitm_acceptor();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut client_side = acceptor.accept(tcp).await.unwrap();
        let mut relay_side = tls_connect(relay).await;
        let _ = tokio::io::copy_bidirectional(&mut client_side, &mut relay_side).await;
    });
    addr
}

#[tokio::test]
async fn a_handshake_relayed_across_two_tls_sessions_does_not_verify() {
    let server = start().await;
    let id = Identity::generate().unwrap();
    let mut conn = Conn::open(mitm(server.addr).await).await;
    let nonce = Nonce::random().unwrap();
    conn.hello(&id, nonce, hello()).await;
    let Some(Message::ServerHello {
        key,
        challenge,
        proof,
        ..
    }) = conn.recv().await
    else {
        panic!("expected serverHello through the relay in the middle");
    };
    // The real relay's key and proof, unchanged, but signed for the relay's own session.
    assert_eq!(key, server.key);
    assert_eq!(
        bound_answer(
            &id,
            nonce,
            server.key,
            &key,
            &challenge,
            &proof,
            &conn.binding,
            now_ms()
        ),
        Err(IdentityError::BadSignature)
    );
    // And a client proof made on the client's session fails at the relay.
    let mut signed = transcript(Side::Client, &challenge, &nonce, &key, &id.public(), None);
    signed.extend_from_slice(&conn.binding.0);
    conn.send(&Message::ClientProof {
        proof: id.sign(&signed),
    })
    .await;
    assert!(refused(&mut conn).await.contains("signature"));
    assert!(
        server
            .relay
            .metrics
            .render()
            .contains("cic_handshakes_ok_total 0")
    );
}
