//! Sign-up codes: the CIC-wide code and each event's code. A code is 60 bits, kept in plain text
//! so an admin can show it again. Rotating or revoking ends the live generation; members it
//! admitted stay. Each generation counts whom it admitted, so after a leak an admin can see what
//! one code brought in.

use std::io;

use serde::{Deserialize, Serialize};

use crate::token;

/// Generations kept for the history; older ones are dropped.
pub const KEEP_GENERATIONS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EndHow {
    Rotated,
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ended {
    pub how: EndHow,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Generation {
    /// 1 for the first code, counting up.
    pub number: u32,
    pub code: String,
    pub created_ms: i64,
    pub admitted: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Codes {
    #[serde(default)]
    pub generations: Vec<Generation>,
}

impl Codes {
    pub fn current(&self) -> Option<&Generation> {
        self.generations.last().filter(|g| g.ended.is_none())
    }

    /// Ends the live code (if any) as rotated and makes a new one; returns it.
    pub fn rotate(&mut self, now_ms: i64) -> io::Result<String> {
        let code = token::code(3)?;
        self.end(EndHow::Rotated, now_ms);
        let number = self.generations.last().map_or(1, |g| g.number + 1);
        self.generations.push(Generation {
            number,
            code: code.clone(),
            created_ms: now_ms,
            admitted: 0,
            ended: None,
        });
        if self.generations.len() > KEEP_GENERATIONS {
            self.generations.remove(0);
        }
        Ok(code)
    }

    /// Ends the live code without a new one. False when there was none.
    pub fn revoke(&mut self, now_ms: i64) -> bool {
        self.end(EndHow::Revoked, now_ms)
    }

    fn end(&mut self, how: EndHow, now_ms: i64) -> bool {
        match self.generations.last_mut() {
            Some(g) if g.ended.is_none() => {
                g.ended = Some(Ended { how, at_ms: now_ms });
                true
            }
            _ => false,
        }
    }

    /// The generation number of the live code, when `typed` is it.
    pub fn check(&self, typed: &str) -> Option<u32> {
        self.current()
            .filter(|g| token::same_code(&g.code, typed))
            .map(|g| g.number)
    }

    pub fn count_admitted(&mut self, number: u32) {
        if let Some(g) = self.generations.iter_mut().find(|g| g.number == number) {
            g.admitted += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_ends_the_old_code_and_counts_per_generation() {
        let mut c = Codes::default();
        assert!(c.current().is_none());
        assert!(!c.revoke(0));
        let first = c.rotate(10).unwrap();
        assert_eq!(first.len(), 14, "60 bits as three groups of four");
        assert_eq!(c.check(&first.to_lowercase()), Some(1));
        c.count_admitted(1);
        let second = c.rotate(20).unwrap();
        assert_eq!(c.check(&first), None);
        assert_eq!(c.check(&second), Some(2));
        let old = &c.generations[0];
        assert_eq!(old.admitted, 1);
        assert_eq!(
            old.ended,
            Some(Ended {
                how: EndHow::Rotated,
                at_ms: 20
            })
        );
        assert!(c.revoke(30));
        assert_eq!(c.check(&second), None);
        assert!(c.current().is_none());
        assert_eq!(c.generations[1].ended.unwrap().how, EndHow::Revoked);
        // A new code after a revoke carries on the numbering.
        c.rotate(40).unwrap();
        assert_eq!(c.current().unwrap().number, 3);
    }

    #[test]
    fn the_history_is_bounded() {
        let mut c = Codes::default();
        for n in 0..(KEEP_GENERATIONS + 5) {
            c.rotate(n as i64).unwrap();
        }
        assert_eq!(c.generations.len(), KEEP_GENERATIONS);
        assert_eq!(c.current().unwrap().number as usize, KEEP_GENERATIONS + 5);
    }
}
