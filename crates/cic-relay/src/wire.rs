//! The `cic://` strings the portal hands out. Every message on the fleet port is fleet-proto's
//! own (0.4.1); a relay is the hosted side, so it offers `connect` and refuses `join`.

use fleet_proto::PublicKey;
use fleet_proto::invite::MAX_INVITE;

/// A connection invite: `cic://<host>:<port>?key=<server key>&connect=<token>[&portal=<url>]`.
/// The key is the relay's long-lived identity, which the app pins; the token is shown once.
/// `portal` is the portal's address, percent-encoded, so the app can open an event's page at
/// `<portal>/events/<id>`; fleet-proto's parser skips it, and it is left out when the invite
/// would pass fleet-proto's length cap.
pub fn connect_invite(
    host: &str,
    port: u16,
    key: &PublicKey,
    token: &str,
    portal: Option<&str>,
) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let invite = format!("cic://{host}:{port}?key={key}&connect={token}");
    match portal {
        Some(url) => {
            let with = format!("{invite}&portal={}", percent_encode(url));
            if with.len() <= MAX_INVITE {
                with
            } else {
                invite
            }
        }
        None => invite,
    }
}

/// Every byte but `A-Z a-z 0-9 - . _ ~` as `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_proto::{Identity, Invite};

    #[test]
    fn invites_parse_as_fleet_proto_reads_them() {
        let key = Identity::from_seed([1; 32]).public();
        let token = fleet_proto::invite::new_connect_token().unwrap();
        let general = connect_invite("cic.example.org", 7443, &key, &token, None);
        let read: Invite = general.parse().unwrap();
        assert_eq!((read.host.as_str(), read.port), ("cic.example.org", 7443));
        assert_eq!(read.key, key);
        assert_eq!(read.connect.as_deref(), Some(token.as_str()));
        assert_eq!((&read.code, &read.event), (&None, &None));
        let v6 = connect_invite("::1", 1, &key, &token, None);
        assert!(v6.starts_with("cic://[::1]:1?"));
        assert!(v6.parse::<Invite>().is_ok());

        // The portal's address rides along, encoded; fleet-proto skips it.
        let with = connect_invite(
            "cic.example.org",
            7443,
            &key,
            &token,
            Some("https://cic.example.org:8443/cic"),
        );
        assert!(
            with.ends_with("&portal=https%3A%2F%2Fcic.example.org%3A8443%2Fcic"),
            "{with}"
        );
        assert_eq!(with.parse::<Invite>().unwrap(), read);
        // Past the cap, it is left out.
        let long = format!("https://{}.org", "a".repeat(MAX_INVITE));
        assert_eq!(
            connect_invite("cic.example.org", 7443, &key, &token, Some(&long)),
            general
        );
    }
}
