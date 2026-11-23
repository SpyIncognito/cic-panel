//! Sign-in for every account, admin or not (plan sections 4 and 10.2): argon2id password
//! hashes, the one-time setup code for the first admin, admin-made reset codes, sessions with an
//! idle and an absolute timeout, and rate limits for logins and sign-ups. The accounts
//! themselves are in [`crate::users`].
//!
//! Hashing is slow on purpose, so callers run [`hash_password`] and [`verify_password`] off the
//! async threads and hold no lock while they do.

use std::collections::HashMap;
use std::io;
use std::sync::OnceLock;

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};

use crate::clock::{HOUR_MS, MINUTE_MS};
use crate::limit::Failures;
use crate::token;
use crate::users::{User, UsersFile};

pub const SETUP_CODE_MS: i64 = 10 * MINUTE_MS;
pub const IDLE_MS: i64 = 30 * MINUTE_MS;
pub const ABSOLUTE_MS: i64 = 12 * HOUR_MS;
pub const MIN_PASSWORD: usize = 12;
pub const MAX_PASSWORD: usize = 256;
/// Failed logins allowed per account, and per address, in [`LOGIN_WINDOW_MS`].
pub const ACCOUNT_FAILURES: usize = 5;
pub const ADDRESS_FAILURES: usize = 20;
pub const LOGIN_WINDOW_MS: i64 = 15 * MINUTE_MS;
/// Wrong sign-up codes per address in [`SIGNUP_FAILURE_WINDOW_MS`].
pub const SIGNUP_FAILURES: usize = 10;
pub const SIGNUP_FAILURE_WINDOW_MS: i64 = 10 * MINUTE_MS;
/// New accounts per address in [`SIGNUP_SUCCESS_WINDOW_MS`] by default, so a leaked code fills
/// the file slowly from one place; `signups_per_hour` in the config changes it.
pub const SIGNUP_SUCCESSES: usize = crate::config::DEFAULT_SIGNUPS_PER_HOUR as usize;
pub const SIGNUP_SUCCESS_WINDOW_MS: i64 = HOUR_MS;

/// A username: 3 to 32 of `a-z 0-9 . _ -`, kept in lower case.
pub fn normalize_username(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    let ok = (3..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    ok.then_some(name)
}

pub fn password_problem(password: &str) -> Option<String> {
    let n = password.chars().count();
    if n < MIN_PASSWORD {
        Some(format!("Use at least {MIN_PASSWORD} characters."))
    } else if n > MAX_PASSWORD {
        Some(format!("Use at most {MAX_PASSWORD} characters."))
    } else {
        None
    }
}

/// argon2id with the crate's defaults (19 MiB, 2 passes, 1 lane) and a random salt.
pub fn hash_password(password: &str) -> io::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| io::Error::other(e.to_string()))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// A hash to check against when the username does not exist, so a wrong name takes as long as
/// a wrong password and does not show which names exist.
pub fn decoy_hash() -> &'static str {
    static DECOY: OnceLock<String> = OnceLock::new();
    DECOY.get_or_init(|| hash_password("decoy password for unknown names").unwrap_or_default())
}

#[derive(Debug, Clone)]
pub struct Session {
    pub user: String,
    /// Signed in with a reset code: only choosing a new password is allowed.
    pub choosing: bool,
    pub created_ms: i64,
    pub last_ms: i64,
    /// A note for the next page shown.
    pub flash: Option<Flash>,
}

/// A one-time note after an action: how it went, and an optional value to copy (an invite link
/// shown once).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flash {
    pub ok: bool,
    pub text: String,
    pub copy: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SetupCode {
    pub code: String,
    pub expires_ms: i64,
}

/// Why a login or setup attempt was turned away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Too many failures; try later.
    Limited,
    Wrong,
}

/// Everything about accounts, kept behind one lock. Sessions and the setup code live in memory
/// only: a restart signs everyone out, and the setup code never reaches the disk.
#[derive(Debug)]
pub struct Auth {
    pub file: UsersFile,
    sessions: HashMap<String, Session>,
    setup: Option<SetupCode>,
    account_failures: Failures,
    address_failures: Failures,
    signup_failures: Failures,
    signup_successes: Failures,
}

impl Auth {
    /// `signups_per_hour`: new accounts one address may make in [`SIGNUP_SUCCESS_WINDOW_MS`].
    pub fn new(file: UsersFile, signups_per_hour: usize) -> Self {
        Self {
            file,
            sessions: HashMap::new(),
            setup: None,
            account_failures: Failures::new(ACCOUNT_FAILURES, LOGIN_WINDOW_MS),
            address_failures: Failures::new(ADDRESS_FAILURES, LOGIN_WINDOW_MS),
            signup_failures: Failures::new(SIGNUP_FAILURES, SIGNUP_FAILURE_WINDOW_MS),
            signup_successes: Failures::new(signups_per_hour, SIGNUP_SUCCESS_WINDOW_MS),
        }
    }

    pub fn needs_setup(&self) -> bool {
        !self.file.has_admin()
    }

    /// A new setup code when no admin exists yet, valid for [`SETUP_CODE_MS`].
    pub fn issue_setup_code(&mut self, now_ms: i64) -> io::Result<Option<SetupCode>> {
        if !self.needs_setup() {
            self.setup = None;
            return Ok(None);
        }
        let code = SetupCode {
            code: token::code(4)?,
            expires_ms: now_ms + SETUP_CODE_MS,
        };
        self.setup = Some(code.clone());
        Ok(Some(code))
    }

    pub fn setup_open(&self, now_ms: i64) -> bool {
        self.needs_setup() && self.setup.as_ref().is_some_and(|s| now_ms < s.expires_ms)
    }

    /// Spends the setup code. Wrong or late codes count as failures from `address`.
    pub fn take_setup_code(
        &mut self,
        code: &str,
        address: &str,
        now_ms: i64,
    ) -> Result<(), Refusal> {
        if self.address_failures.blocked(address, now_ms) {
            return Err(Refusal::Limited);
        }
        let good = self.setup_open(now_ms)
            && self
                .setup
                .as_ref()
                .is_some_and(|s| token::same_code(&s.code, code));
        if good {
            self.setup = None;
            Ok(())
        } else {
            self.address_failures.fail(address, now_ms);
            Err(Refusal::Wrong)
        }
    }

    /// Before checking a password: whether this account or address may try now.
    pub fn may_try(&mut self, username: &str, address: &str, now_ms: i64) -> bool {
        !self.account_failures.blocked(username, now_ms)
            && !self.address_failures.blocked(address, now_ms)
    }

    pub fn failed(&mut self, username: &str, address: &str, now_ms: i64) {
        self.account_failures.fail(username, now_ms);
        self.address_failures.fail(address, now_ms);
    }

    pub fn succeeded(&mut self, username: &str) {
        self.account_failures.clear(username);
    }

    /// Before a sign-up: `Err` with the reason when this address must wait.
    pub fn may_sign_up(&mut self, address: &str, now_ms: i64) -> Result<(), &'static str> {
        if self.signup_failures.blocked(address, now_ms) {
            Err("Too many wrong codes. Wait 10 minutes and try again.")
        } else if self.signup_successes.blocked(address, now_ms) {
            Err("Too many new accounts from this address. Try again in an hour.")
        } else {
            Ok(())
        }
    }

    pub fn sign_up_failed(&mut self, address: &str, now_ms: i64) {
        self.signup_failures.fail(address, now_ms);
    }

    pub fn signed_up(&mut self, address: &str, now_ms: i64) {
        self.signup_successes.fail(address, now_ms);
    }

    /// Spends the user's reset code when `typed` is it and it is still live.
    pub fn take_reset(&mut self, user: &str, typed: &str, now_ms: i64) -> bool {
        let Some(u) = self.file.by_id_mut(user) else {
            return false;
        };
        let good = u.reset_live(now_ms)
            && u.reset.as_ref().is_some_and(|r| {
                let digest = token::digest(&token::normalize_code(typed));
                token::ct_eq(r.digest.as_bytes(), digest.as_bytes())
            });
        if good {
            u.reset = None;
        }
        good
    }

    /// A new session for `user`, replacing `old` if given, so a login never reuses a token.
    pub fn start_session(
        &mut self,
        user: &str,
        old: Option<&str>,
        choosing: bool,
        now_ms: i64,
    ) -> io::Result<String> {
        if let Some(old) = old {
            self.sessions.remove(old);
        }
        let token = token::token()?;
        self.sessions.insert(
            token.clone(),
            Session {
                user: user.to_owned(),
                choosing,
                created_ms: now_ms,
                last_ms: now_ms,
                flash: None,
            },
        );
        Ok(token)
    }

    pub fn set_flash(&mut self, token: &str, flash: Flash) {
        if let Some(s) = self.sessions.get_mut(token) {
            s.flash = Some(flash);
        }
    }

    pub fn take_flash(&mut self, token: &str) -> Option<Flash> {
        self.sessions.get_mut(token).and_then(|s| s.flash.take())
    }

    /// The user a session belongs to, and whether it may only choose a password, touching it;
    /// `None` once it has timed out, or its account is gone or revoked.
    pub fn session(&mut self, token: &str, now_ms: i64) -> Option<(User, bool)> {
        self.sessions
            .retain(|_, s| now_ms - s.last_ms < IDLE_MS && now_ms - s.created_ms < ABSOLUTE_MS);
        let session = self.sessions.get_mut(token)?;
        let user = self
            .file
            .by_id(&session.user)
            .filter(|u| !u.revoked)?
            .clone();
        session.last_ms = now_ms;
        Some((user, session.choosing))
    }

    /// The session may do more than choose a password from now on.
    pub fn chosen(&mut self, token: &str) {
        if let Some(s) = self.sessions.get_mut(token) {
            s.choosing = false;
        }
    }

    pub fn end_session(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    /// Ends every session of `user` but `keep`.
    pub fn end_sessions_of(&mut self, user: &str, keep: Option<&str>) {
        self.sessions
            .retain(|t, s| s.user != user || Some(t.as_str()) == keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::users::{FIRST_CODE_MS, ResetCode, Via};

    fn admin(name: &str) -> User {
        let mut u = UsersFile::default()
            .new_user(name.to_owned(), None, String::new(), Via::Setup, 0)
            .unwrap();
        u.id = format!("id-{name}");
        u.admin = true;
        u
    }

    #[test]
    fn passwords_hash_with_argon2id_and_verify() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2id$"), "{hash}");
        assert!(verify_password("correct horse battery", &hash));
        assert!(!verify_password("wrong horse battery", &hash));
        assert!(!verify_password("x", "not a hash"));
        assert_ne!(hash, hash_password("correct horse battery").unwrap());
    }

    #[test]
    fn usernames_and_passwords_are_checked() {
        assert_eq!(
            normalize_username(" Ops.Lead "),
            Some("ops.lead".to_owned())
        );
        for bad in ["ab", "a b c", "<script>", &"x".repeat(33)] {
            assert_eq!(normalize_username(bad), None, "{bad}");
        }
        assert!(password_problem("short").is_some());
        assert!(password_problem("twelve chars").is_none());
        assert!(password_problem(&"x".repeat(MAX_PASSWORD + 1)).is_some());
    }

    #[test]
    fn the_setup_code_is_single_use_and_expires() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        let code = auth.issue_setup_code(0).unwrap().unwrap();
        assert!(auth.setup_open(SETUP_CODE_MS - 1));
        assert_eq!(
            auth.take_setup_code("WRONG-CODE", "ip", 1),
            Err(Refusal::Wrong)
        );
        assert_eq!(auth.take_setup_code(&code.code, "ip", 2), Ok(()));
        assert_eq!(
            auth.take_setup_code(&code.code, "ip", 3),
            Err(Refusal::Wrong)
        );

        let code = auth.issue_setup_code(0).unwrap().unwrap();
        assert!(!auth.setup_open(SETUP_CODE_MS));
        assert_eq!(
            auth.take_setup_code(&code.code, "ip2", SETUP_CODE_MS),
            Err(Refusal::Wrong)
        );

        // No code once an admin exists.
        auth.file.users.push(admin("a"));
        assert!(auth.issue_setup_code(0).unwrap().is_none());
        assert!(!auth.setup_open(0));
    }

    #[test]
    fn setup_guesses_are_limited_per_address() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        let code = auth.issue_setup_code(0).unwrap().unwrap();
        for _ in 0..ADDRESS_FAILURES {
            let _ = auth.take_setup_code("AAAA-AAAA-AAAA-AAAA", "ip", 1);
        }
        assert_eq!(
            auth.take_setup_code(&code.code, "ip", 2),
            Err(Refusal::Limited)
        );
        assert_eq!(auth.take_setup_code(&code.code, "other", 2), Ok(()));
    }

    #[test]
    fn sessions_time_out_idle_and_absolute() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        auth.file.users.push(admin("a"));
        let t = auth.start_session("id-a", None, false, 0).unwrap();
        assert!(auth.session(&t, IDLE_MS - 1).is_some());
        // Touched at IDLE_MS - 1, so still alive just under one idle period later.
        assert!(auth.session(&t, 2 * IDLE_MS - 2).is_some());
        assert!(auth.session(&t, 3 * IDLE_MS).is_none());

        let t = auth.start_session("id-a", None, false, 0).unwrap();
        let mut now = 0;
        while now + IDLE_MS / 2 < ABSOLUTE_MS {
            now += IDLE_MS / 2;
            assert!(auth.session(&t, now).is_some(), "{now}");
        }
        assert!(auth.session(&t, ABSOLUTE_MS).is_none());
    }

    #[test]
    fn a_new_login_replaces_the_old_session() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        auth.file.users.push(admin("a"));
        let old = auth.start_session("id-a", None, false, 0).unwrap();
        let new = auth.start_session("id-a", Some(&old), false, 1).unwrap();
        assert_ne!(old, new);
        assert!(auth.session(&old, 2).is_none());
        assert!(auth.session(&new, 2).is_some());
        auth.end_sessions_of("id-a", None);
        assert!(auth.session(&new, 3).is_none());
    }

    #[test]
    fn logins_are_limited_per_account_and_address() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        for _ in 0..ACCOUNT_FAILURES {
            assert!(auth.may_try("a", "ip1", 0));
            auth.failed("a", "ip1", 0);
        }
        assert!(!auth.may_try("a", "ip2", 0));
        assert!(auth.may_try("b", "ip1", 0));
        assert!(auth.may_try("a", "ip2", LOGIN_WINDOW_MS));
        for i in 0..ADDRESS_FAILURES {
            auth.failed(&format!("u{i}"), "ip3", 0);
        }
        assert!(!auth.may_try("fresh", "ip3", 0));
    }

    #[test]
    fn revoked_accounts_lose_their_sessions() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        auth.file.users.push(admin("a"));
        let t = auth.start_session("id-a", None, true, 0).unwrap();
        assert_eq!(auth.session(&t, 1).map(|(_, c)| c), Some(true));
        auth.chosen(&t);
        assert_eq!(auth.session(&t, 2).map(|(_, c)| c), Some(false));
        auth.file.users[0].revoked = true;
        assert!(auth.session(&t, 3).is_none());
    }

    #[test]
    fn a_reset_code_is_spent_once_and_expires() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        auth.file.users.push(admin("a"));
        let code = token::code(3).unwrap();
        let reset = ResetCode {
            digest: token::digest(&token::normalize_code(&code)),
            by: "id-a".to_owned(),
            created_ms: 0,
            expires_ms: FIRST_CODE_MS,
        };
        auth.file.users[0].reset = Some(reset.clone());
        assert!(!auth.take_reset("id-a", "AAAA-AAAA-AAAA", 1));
        assert!(auth.take_reset("id-a", &code.to_lowercase(), 1));
        assert!(!auth.take_reset("id-a", &code, 2));
        auth.file.users[0].reset = Some(reset);
        assert!(!auth.take_reset("id-a", &code, FIRST_CODE_MS));
        assert!(!auth.take_reset("nobody", &code, 0));
    }

    #[test]
    fn sign_ups_are_limited_per_address() {
        let mut auth = Auth::new(UsersFile::default(), SIGNUP_SUCCESSES);
        for _ in 0..SIGNUP_FAILURES {
            assert!(auth.may_sign_up("ip", 0).is_ok());
            auth.sign_up_failed("ip", 0);
        }
        assert!(auth.may_sign_up("ip", 1).is_err());
        assert!(auth.may_sign_up("ip", SIGNUP_FAILURE_WINDOW_MS).is_ok());
        for _ in 0..SIGNUP_SUCCESSES {
            assert!(auth.may_sign_up("ip2", 0).is_ok());
            auth.signed_up("ip2", 0);
        }
        assert!(
            auth.may_sign_up("ip2", SIGNUP_SUCCESS_WINDOW_MS - 1)
                .is_err()
        );
        assert!(auth.may_sign_up("ip2", SIGNUP_SUCCESS_WINDOW_MS).is_ok());
    }
}
