use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub token: String,
    pub actor: String,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone)]
struct OneTimeToken {
    actor: String,
    expires_at_unix: u64,
}

/// Manages single-use `/pulse web` login tokens and long-lived authenticated sessions.
pub struct AuthManager {
    one_time_tokens: DashMap<String, OneTimeToken>,
    sessions: DashMap<String, SessionInfo>,
}

impl Default for AuthManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthManager {
    pub fn new() -> Self {
        Self {
            one_time_tokens: DashMap::new(),
            sessions: DashMap::new(),
        }
    }

    fn now_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn random_hex(num_bytes: usize) -> String {
        let mut buf = vec![0u8; num_bytes];
        let _ = getrandom::getrandom(&mut buf);
        let mut out = String::with_capacity(num_bytes * 2);
        for b in buf {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    pub fn issue_one_time_token(&self, actor: impl Into<String>, ttl_secs: u64) -> String {
        let now = Self::now_unix();
        self.one_time_tokens.retain(|_, v| v.expires_at_unix > now);

        let token = Self::random_hex(24);
        self.one_time_tokens.insert(
            token.clone(),
            OneTimeToken {
                actor: actor.into(),
                expires_at_unix: now + ttl_secs.max(30),
            },
        );
        token
    }

    pub fn exchange_token(&self, token: &str, session_ttl_secs: u64) -> Option<SessionInfo> {
        let (_, entry) = self.one_time_tokens.remove(token)?;
        let now = Self::now_unix();
        if entry.expires_at_unix < now {
            return None;
        }
        self.sessions.retain(|_, s| s.expires_at_unix > now);

        let session_token = Self::random_hex(32);
        let info = SessionInfo {
            token: session_token.clone(),
            actor: entry.actor,
            expires_at_unix: now + session_ttl_secs.max(300),
        };
        self.sessions.insert(session_token, info.clone());
        Some(info)
    }

    pub fn verify_session(&self, session_token: &str) -> Option<SessionInfo> {
        let now = Self::now_unix();
        let entry = self.sessions.get(session_token)?;
        if entry.expires_at_unix < now {
            drop(entry);
            self.sessions.remove(session_token);
            return None;
        }
        Some(entry.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_time_token_works_once_and_issues_valid_session() {
        let auth = AuthManager::new();
        let ott = auth.issue_one_time_token("Admin", 120);

        let sess = auth.exchange_token(&ott, 3600).expect("first exchange succeeds");
        assert_eq!(sess.actor, "Admin");
        assert!(auth.verify_session(&sess.token).is_some());

        // Single-use enforcement
        assert!(auth.exchange_token(&ott, 3600).is_none());
    }
}
