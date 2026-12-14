//! Checks the access tokens that WorkOS AuthKit issues to Claude, and lets in one person.
//!
//! This proves that whoever connected Claude signed in to AuthKit as the owner. It says nothing
//! about which Claude account is calling.

use std::{
    sync::RwLock,
    time::{Duration, Instant},
};

use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{Jwk, JwkSet, KeyOperations, PublicKeyUse},
};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::{Result, config::Config, refuse};

const KEYS_MAX_AGE: Duration = Duration::from_secs(3600);
/// Anyone can send a token that names an unknown key, so fetching is limited.
const FETCH_AT_MOST_EVERY: Duration = Duration::from_secs(30);
/// After a fetch that failed, or whose caller hung up.
const RETRY_AFTER: Duration = Duration::from_secs(3);
const MAX_KEYS_ANSWER: usize = 256 * 1024;
/// For clocks that differ. A token can be used this many seconds longer than it says.
const LEEWAY: u64 = 60;

#[derive(Debug, PartialEq)]
pub enum Denied {
    NoToken,
    BadToken,
    /// A valid token of somebody else.
    NotOwner,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    /// Set on tokens of WorkOS agent identities, which the same keys sign.
    sub_profile: Option<serde_json::Value>,
    /// Set when somebody acts for the user: impersonation and token exchange.
    act: Option<serde_json::Value>,
}

struct Keys {
    set: JwkSet,
    fetched: Instant,
}

pub struct Auth {
    owner: String,
    rules: Validation,
    keys_url: String,
    http: reqwest::Client,
    keys: RwLock<Option<Keys>>,
    /// Held while fetching, so that only one request does. No fetch before this time.
    next_fetch: Mutex<Option<Instant>>,
}

impl Auth {
    pub fn new(config: &Config) -> Self {
        // The algorithm is fixed here and never taken from the token.
        let mut rules = Validation::new(Algorithm::RS256);
        rules.set_issuer(&[&config.issuer]);
        rules.set_audience(&[&config.public_url]);
        rules.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        rules.validate_nbf = true;
        rules.leeway = LEEWAY;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("the HTTP client starts");
        let keys_url = format!("{}/oauth2/jwks", config.issuer);
        Auth {
            owner: config.owner.clone(),
            rules,
            keys_url,
            http,
            keys: RwLock::default(),
            next_fetch: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub fn with_keys_from(self, keys_url: String) -> Self {
        Auth { keys_url, ..self }
    }

    /// `header` is the value of the Authorization header.
    pub async fn check_token(&self, header: Option<&str>) -> Result<(), Denied> {
        let token = header.and_then(|value| value.split_once(' '));
        let token = match token {
            Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => token.trim(),
            _ => return Err(Denied::NoToken),
        };
        let id = decode_header(token).ok().and_then(|header| header.kid).ok_or(Denied::BadToken)?;
        let key = self.key(&id).await.ok_or(Denied::BadToken)?;
        let claims = decode::<Claims>(token, &key, &self.rules).map_err(|_| Denied::BadToken)?.claims;
        if claims.sub != self.owner || claims.sub_profile.is_some() || claims.act.is_some() {
            return Err(Denied::NotOwner);
        }
        Ok(())
    }

    /// For `kaylee check`.
    pub async fn check(&self) -> Result<String> {
        match self.fetch().await {
            Some(set) => Ok(format!("{} from AuthKit", set.keys.len())),
            None => refuse("AuthKit gave no keys; check KAYLEE_AUTHKIT_URL"),
        }
    }

    /// Keys that are known keep working while new ones are fetched, and when AuthKit cannot be reached.
    async fn key(&self, id: &str) -> Option<DecodingKey> {
        let (mut key, fresh) = self.known(id);
        if key.is_none() || !fresh {
            let turn = match key {
                Some(_) => self.next_fetch.try_lock().ok(),
                None => Some(self.next_fetch.lock().await),
            };
            if let Some(mut next_fetch) = turn {
                // Another request may have fetched them in the meantime.
                let (found, fresh) = self.known(id);
                key = found;
                if (key.is_none() || !fresh) && next_fetch.is_none_or(|at| Instant::now() >= at) {
                    // Set first, as a caller who hangs up ends this here.
                    *next_fetch = Some(Instant::now() + RETRY_AFTER);
                    if let Some(set) = self.fetch().await {
                        *next_fetch = Some(Instant::now() + FETCH_AT_MOST_EVERY);
                        *self.keys.write().expect("nothing panics while holding this") =
                            Some(Keys { set, fetched: Instant::now() });
                        key = self.known(id).0;
                    }
                }
            }
        }
        DecodingKey::from_jwk(&key?).ok()
    }

    /// The key, and whether the keys were fetched recently.
    fn known(&self, id: &str) -> (Option<Jwk>, bool) {
        match &*self.keys.read().expect("nothing panics while holding this") {
            Some(keys) => {
                (keys.set.find(id).filter(|key| is_for_signatures(key)).cloned(), keys.fetched.elapsed() < KEYS_MAX_AGE)
            }
            None => (None, false),
        }
    }

    async fn fetch(&self) -> Option<JwkSet> {
        let mut answer = self.http.get(&self.keys_url).send().await.ok()?.error_for_status().ok()?;
        let mut text = Vec::new();
        while let Some(part) = answer.chunk().await.ok()? {
            text.extend_from_slice(&part);
            if text.len() > MAX_KEYS_ANSWER {
                return None;
            }
        }
        serde_json::from_slice(&text).ok().filter(|set: &JwkSet| !set.keys.is_empty())
    }
}

fn is_for_signatures(key: &Jwk) -> bool {
    key.common.public_key_use.as_ref().is_none_or(|usage| *usage == PublicKeyUse::Signature)
        && key.common.key_operations.as_ref().is_none_or(|uses| uses.contains(&KeyOperations::Verify))
}
