//! TLS channel binding for the identity handshake.
//!
//! Members pin the relay's identity key, not its certificate, so without a binding a man in the
//! middle could end TLS on each side and pass the handshake through unchanged. With
//! `tls-binding`, both proofs sign the fleet-proto transcript followed by a value exported from
//! this TLS session (RFC 8446 section 7.5), which differs on the two sessions of such a relay.
//!
//! Signed bytes: `fleet_proto::identity::transcript(side, .., Some(binding))`, which is the
//! transcript then the 32 exporter bytes.
//!
//! This mirrors `fleet_proto::identity::ChallengeIssuer` (one answer per challenge, within the
//! window), which signs and verifies the transcript alone.

use std::collections::HashMap;

use fleet_proto::identity::{CHALLENGE_WINDOW_MS, MAX_PENDING, Side, transcript};
use fleet_proto::{
    Challenge, Identity, IdentityError, Nonce, PublicKey, Signature, TLS_BINDING_LABEL, TlsBinding,
};
use rustls::ConnectionCommon;

pub const EXPORTER_LABEL: &[u8] = TLS_BINDING_LABEL;
pub const BINDING_LEN: usize = 32;

/// The exporter value of one TLS session.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Binding(pub [u8; BINDING_LEN]);

impl std::fmt::Debug for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Binding(..)")
    }
}

impl Binding {
    /// From a connection past its TLS handshake. No context: under TLS 1.3 (the only version
    /// the fleet port speaks) that is the same as an empty one.
    pub fn export<D>(tls: &ConnectionCommon<D>) -> Result<Self, rustls::Error> {
        tls.export_keying_material([0u8; BINDING_LEN], EXPORTER_LABEL, None)
            .map(Self)
    }
}

/// The bytes a proof signs: the fleet-proto transcript, then the binding.
pub fn bound_transcript(
    side: Side,
    challenge: &Challenge,
    client_nonce: &Nonce,
    server: &PublicKey,
    client: &PublicKey,
    binding: &Binding,
) -> Vec<u8> {
    transcript(
        side,
        challenge,
        client_nonce,
        server,
        client,
        Some(&TlsBinding(binding.0)),
    )
}

/// Issues challenges and accepts each answer once, within the window, both bound to the session.
#[derive(Default)]
pub struct Issuer {
    pending: HashMap<Nonce, i64>,
}

impl Issuer {
    /// A fresh challenge, with the server's proof for this client on this session.
    pub fn issue(
        &mut self,
        server: &Identity,
        client: &PublicKey,
        client_nonce: &Nonce,
        binding: &Binding,
        now_ms: i64,
    ) -> Result<(Challenge, Signature), IdentityError> {
        self.pending
            .retain(|_, issued| now_ms - *issued <= CHALLENGE_WINDOW_MS);
        if self.pending.len() >= MAX_PENDING
            && let Some(oldest) = self
                .pending
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(n, _)| *n)
        {
            self.pending.remove(&oldest);
        }
        let challenge = Challenge {
            nonce: Nonce::random()?,
            timestamp_ms: now_ms,
        };
        self.pending.insert(challenge.nonce, now_ms);
        let proof = server.sign(&bound_transcript(
            Side::Server,
            &challenge,
            client_nonce,
            &server.public(),
            client,
            binding,
        ));
        Ok((challenge, proof))
    }

    /// The client's answer, checked against this side's own binding. A challenge is spent by
    /// its first answer, right or wrong.
    #[allow(clippy::too_many_arguments)]
    pub fn accept(
        &mut self,
        server: &PublicKey,
        client: &PublicKey,
        client_nonce: &Nonce,
        challenge: &Challenge,
        proof: &Signature,
        binding: &Binding,
        now_ms: i64,
    ) -> Result<(), IdentityError> {
        let issued = self
            .pending
            .remove(&challenge.nonce)
            .ok_or(IdentityError::Replayed)?;
        if issued != challenge.timestamp_ms || now_ms - issued > CHALLENGE_WINDOW_MS {
            return Err(IdentityError::Stale);
        }
        client.verify(
            &bound_transcript(
                Side::Client,
                challenge,
                client_nonce,
                server,
                client,
                binding,
            ),
            proof,
        )
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn the_signed_bytes_are_the_transcript_then_the_binding() {
        let (s, c) = (Identity::from_seed([1; 32]), Identity::from_seed([2; 32]));
        let challenge = Challenge {
            nonce: Nonce::random().unwrap(),
            timestamp_ms: NOW,
        };
        let nonce = Nonce::random().unwrap();
        let b = Binding([9; BINDING_LEN]);
        let plain = transcript(
            Side::Client,
            &challenge,
            &nonce,
            &s.public(),
            &c.public(),
            None,
        );
        let bound = bound_transcript(
            Side::Client,
            &challenge,
            &nonce,
            &s.public(),
            &c.public(),
            &b,
        );
        assert_eq!(bound.len(), 193);
        assert!(bound.starts_with(b"fleet-proto identity v1\0C"));
        assert_eq!(&bound[89..97], &NOW.to_be_bytes());
        assert_eq!(&bound[97..129], s.public().as_bytes());
        assert_eq!(&bound[129..161], c.public().as_bytes());
        assert_eq!(bound.len(), plain.len() + BINDING_LEN);
        assert_eq!(&bound[..plain.len()], plain.as_slice());
        assert_eq!(&bound[plain.len()..], &[9; BINDING_LEN]);
    }

    #[test]
    fn a_proof_verifies_only_on_its_own_session() {
        let (server, client) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let nonce = Nonce::random().unwrap();
        let (ours, theirs) = (Binding([1; BINDING_LEN]), Binding([2; BINDING_LEN]));
        let answer = |issuer: &mut Issuer, binding: &Binding, signed_with: Option<&Binding>| {
            let (challenge, server_proof) = issuer
                .issue(&server, &client.public(), &nonce, binding, NOW)
                .unwrap();
            let server_bytes = bound_transcript(
                Side::Server,
                &challenge,
                &nonce,
                &server.public(),
                &client.public(),
                binding,
            );
            server
                .public()
                .verify(&server_bytes, &server_proof)
                .unwrap();
            let client_bytes = match signed_with {
                Some(b) => bound_transcript(
                    Side::Client,
                    &challenge,
                    &nonce,
                    &server.public(),
                    &client.public(),
                    b,
                ),
                None => transcript(
                    Side::Client,
                    &challenge,
                    &nonce,
                    &server.public(),
                    &client.public(),
                    None,
                ),
            };
            let proof = client.sign(&client_bytes);
            issuer.accept(
                &server.public(),
                &client.public(),
                &nonce,
                &challenge,
                &proof,
                binding,
                NOW + 10,
            )
        };
        let mut issuer = Issuer::default();
        assert_eq!(answer(&mut issuer, &ours, Some(&ours)), Ok(()));
        assert_eq!(
            answer(&mut issuer, &ours, Some(&theirs)),
            Err(IdentityError::BadSignature)
        );
        assert_eq!(
            answer(&mut issuer, &ours, None),
            Err(IdentityError::BadSignature)
        );
        assert_eq!(issuer.pending(), 0);

        // The server's proof for one session does not verify with another's binding.
        let (challenge, proof) = issuer
            .issue(&server, &client.public(), &nonce, &ours, NOW)
            .unwrap();
        let elsewhere = bound_transcript(
            Side::Server,
            &challenge,
            &nonce,
            &server.public(),
            &client.public(),
            &theirs,
        );
        assert_eq!(
            server.public().verify(&elsewhere, &proof),
            Err(IdentityError::BadSignature)
        );
    }

    #[test]
    fn an_answer_is_taken_once_and_in_time() {
        let (server, client) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let nonce = Nonce::random().unwrap();
        let b = Binding([3; BINDING_LEN]);
        let mut issuer = Issuer::default();
        let (challenge, _) = issuer
            .issue(&server, &client.public(), &nonce, &b, NOW)
            .unwrap();
        let proof = client.sign(&bound_transcript(
            Side::Client,
            &challenge,
            &nonce,
            &server.public(),
            &client.public(),
            &b,
        ));
        let accept = |issuer: &mut Issuer, now| {
            issuer.accept(
                &server.public(),
                &client.public(),
                &nonce,
                &challenge,
                &proof,
                &b,
                now,
            )
        };
        assert_eq!(
            accept(&mut issuer, NOW + CHALLENGE_WINDOW_MS + 1),
            Err(IdentityError::Stale)
        );
        let (challenge2, _) = issuer
            .issue(&server, &client.public(), &nonce, &b, NOW)
            .unwrap();
        assert_ne!(challenge2.nonce, challenge.nonce);
        assert_eq!(accept(&mut issuer, NOW + 1), Err(IdentityError::Replayed));
    }
}
