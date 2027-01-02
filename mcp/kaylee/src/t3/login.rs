//! Kaylee's sign-in to T3 Code: OAuth with PKCE, as any MCP client does it. T3 gives a token for 30 days
//! that cannot be renewed, so the owner runs `kaylee t3-login` about once a month. The approval comes from the owner's
//! browser, or from `pairing`, which gives T3 a code instead.

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Result, config::read_secret, refuse};

/// Nothing listens there. The browser shows the address it was sent to, and the owner pastes that.
const REDIRECT: &str = "http://127.0.0.1:38765/callback";
/// T3 gives this one only with Full access, which Kaylee needs: T3 refuses to message, stop or settle a
/// thread that may do more than the client that asks.
const FULL_ACCESS: &str = "settings:write";
const DAY: u64 = 24 * 60 * 60;
const WARN_DAYS: u64 = 7;

/// What the file holds. The token never goes into a log, a result or an error.
#[derive(Serialize, Deserialize)]
pub struct SignIn {
    token: String,
    /// In seconds since 1970.
    expires_at: u64,
}

pub fn file(home: &Path) -> PathBuf {
    home.join(".config/kaylee/t3-token")
}

impl SignIn {
    /// Read for every call, so that a new sign-in needs no restart.
    pub fn read(file: &Path) -> Result<SignIn> {
        if !file.exists() {
            return refuse("Kaylee is not signed in to T3. The owner has to run `kaylee t3-login` on the host");
        }
        let text = read_secret(file, "the file with Kaylee's T3 sign-in")?;
        let Ok(sign_in) = serde_json::from_str::<SignIn>(&text) else {
            return refuse(
                "the file with Kaylee's T3 sign-in is damaged. The owner has to run `kaylee t3-login` on the host",
            );
        };
        if sign_in.expires_at <= now() {
            return refuse(
                "Kaylee's T3 sign-in has expired, as it does every month. The owner has to run `kaylee t3-login` on \
                 the host",
            );
        }
        Ok(sign_in)
    }

    /// The token in the file, only to end it. It is there too when `read` refuses the file: others may have copied a
    /// token that they could read, so that one above all has to end.
    fn token_to_end(file: &Path) -> Option<String> {
        let held: Value = serde_json::from_str(&fs::read_to_string(file).ok()?).ok()?;
        held["token"].as_str().map(str::to_owned)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn days_left(&self) -> u64 {
        self.expires_at.saturating_sub(now()) / DAY
    }

    /// For the caller to pass on, once there is little time left.
    pub fn warning(&self) -> Option<String> {
        let left = self.expires_at.saturating_sub(now());
        let when = match left / DAY {
            _ if left > WARN_DAYS * DAY => return None,
            0 => "in less than a day".into(),
            1 => "in 1 day".into(),
            days => format!("in {days} days"),
        };
        Some(format!(
            "Kaylee's T3 sign-in ends {when}. Tell the owner to run `kaylee t3-login` on the host before that"
        ))
    }

    /// Replaces the file in one step, and only its owner can read it.
    fn save(&self, file: &Path) -> Result<()> {
        let new = file.with_extension("new");
        let write = || {
            let folder = file.parent().expect("the file is in a folder");
            DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
            match fs::remove_file(&new) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let mut out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
            out.write_all(serde_json::to_string(self).expect("it is plain data").as_bytes())?;
            out.sync_all()?;
            fs::rename(&new, file)
        };
        write()
            .or_else(|error| refuse(format!("the sign-in could not be saved in {}: {}", file.display(), error.kind())))
    }
}

/// A sign-in that waits for the approval.
pub struct Login {
    /// For the owner's browser.
    pub link: String,
    /// What the link asks for, by name. `approve` sends the same.
    asked: Vec<(&'static str, String)>,
    http: reqwest::Client,
    server: String,
    resource: String,
    client: String,
    state: String,
    verifier: String,
}

impl Login {
    /// `url` is T3's MCP server. Its sign-in is at the same address.
    pub async fn begin(url: &str) -> Result<Login> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .expect("the HTTP client starts");
        let server = format!("{}/oauth/mcp", url.trim_end_matches("/mcp"));
        let new = json!({ "client_name": "Kaylee", "redirect_uris": [REDIRECT] });
        let answer = match http.post(format!("{server}/register")).json(&new).send().await {
            Ok(answer) if answer.status().is_success() => answer.json::<Value>().await.unwrap_or_default(),
            Ok(answer) => return refuse(format!("T3 refused a new client, with status {}", answer.status())),
            Err(_) => return refuse(format!("cannot reach T3 at {url}")),
        };
        let Some(client) = answer["client_id"].as_str().map(str::to_owned) else {
            return refuse("T3 gave no client id; was it updated?");
        };
        let (state, verifier) = (secret(), secret());
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let asked = vec![
            ("response_type", "code".into()),
            ("client_id", client.clone()),
            ("redirect_uri", REDIRECT.into()),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256".into()),
            ("state", state.clone()),
            ("resource", url.into()),
        ];
        let link = Url::parse_with_params(&format!("{server}/authorize"), &asked);
        let link = link.or_else(|_| refuse("KAYLEE_T3_URL is not an address"))?.into();
        Ok(Login { link, asked, http, server, resource: url.into(), client, state, verifier })
    }

    /// Approves the sign-in with a pairing code of T3's, as T3's own page does. The answer is the address that page
    /// would go to. It has a code in it, so it is as secret as the pairing code, and neither is in a refusal.
    pub async fn approve(&self, code: &str) -> Result<String> {
        let authorization: HashMap<_, _> = self.asked.iter().map(|(name, value)| (*name, value)).collect();
        let decision = json!({ "_tag": "pairing-code", "code": code, "access": "full-access" });
        let body = json!({ "authorization": authorization, "decision": decision });
        let answer = match self.http.post(format!("{}/decision", self.server)).json(&body).send().await {
            Ok(answer) if answer.status() == StatusCode::OK => answer.json::<Value>().await.unwrap_or_default(),
            Ok(answer) => return refuse(format!("T3 refused the pairing code, with status {}", answer.status())),
            Err(_) => return refuse("T3 did not answer"),
        };
        match answer["redirectTo"].as_str() {
            Some(address) => Ok(address.into()),
            None => refuse("T3 did not say whether it took the pairing code"),
        }
    }

    /// `address` is what the browser showed after the approval. Saves the sign-in, and ends the one before.
    pub async fn finish(&self, address: &str, file: &Path) -> Result<SignIn> {
        let new = self.redeem(address).await?;
        self.keep(&new, file).await?;
        Ok(new)
    }

    /// The sign-in that the approval is good for. It is not saved yet.
    pub async fn redeem(&self, address: &str) -> Result<SignIn> {
        let code = self.code(address)?;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", REDIRECT),
            ("client_id", &self.client),
            ("code_verifier", &self.verifier),
            ("resource", &self.resource),
        ];
        let answer = match self.post("token", &form).await {
            Some(answer) if answer.status().is_success() => answer.json::<Value>().await.unwrap_or_default(),
            Some(_) => {
                return refuse(
                    "T3 did not accept that address. It works once, for a minute; run `kaylee t3-login` again",
                );
            }
            None => return refuse("T3 did not answer; run `kaylee t3-login` again"),
        };
        let (Some(token), Some(seconds)) = (answer["access_token"].as_str(), answer["expires_in"].as_u64()) else {
            return refuse("T3 gave no sign-in; was it updated?");
        };
        let new = SignIn { token: token.into(), expires_at: now().saturating_add(seconds) };
        if !answer["scope"].as_str().unwrap_or_default().split(' ').any(|scope| scope == FULL_ACCESS) {
            self.end(&new.token).await;
            return refuse("Kaylee needs Full access; run `kaylee t3-login` again and choose that on T3's page");
        }
        Ok(new)
    }

    /// Saves the sign-in, and ends the one before, also when that one could no longer be used.
    pub async fn keep(&self, new: &SignIn, file: &Path) -> Result<()> {
        let before = SignIn::token_to_end(file);
        if let Err(why) = new.save(file) {
            self.end(&new.token).await;
            return Err(why);
        }
        if let Some(before) = before {
            self.end(&before).await;
        }
        Ok(())
    }

    /// The code in the address, if that belongs to this sign-in.
    fn code(&self, address: &str) -> Result<String> {
        let Ok(address) = Url::parse(address.trim()) else {
            return refuse("that is not an address; copy all of it from the browser's address bar");
        };
        let get = |name: &str| address.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
        if !address.as_str().starts_with(REDIRECT) || get("state").as_ref() != Some(&self.state) {
            return refuse(
                "that is not the address T3 sent the browser to for this sign-in; run `kaylee t3-login` again",
            );
        }
        match get("code") {
            Some(code) => Ok(code),
            None => refuse("the sign-in was not approved"),
        }
    }

    /// Best effort: a token that stays behind ends by itself within a month.
    async fn end(&self, token: &str) {
        self.post("revoke", &[("token", token)]).await;
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Option<reqwest::Response> {
        self.http.post(format!("{}/{path}", self.server)).form(form).send().await.ok()
    }
}

fn secret() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}
